//! The JSON control channel's UI side. The app's TCP server turns each request line into a
//! [`ControlRequest`]; they are handled on the UI thread here, so every command an agent sends
//! goes through exactly the same code as a click.
//!
//! Methods:
//! - `engine.execute {command, params}` (alias `command`): run any command programmatically (no dialogs)
//! - `engine.commands {filter?}`, `engine.parity`, `session.inspect {detail?}`, `ui.inspect`
//! - `ui.menu.list`, `ui.menu.invoke {path: "Track > New..." | id}` (menu-style: may open dialogs)
//! - `ui.click {x,y,button?,count?,mods?}`, `ui.move {x,y}`, `ui.drag {x,y,to_x,to_y,steps?}`
//! - `ui.scroll {x,y,dx?,dy?,unit?,steps?,mods?}` (trackpad swipe or wheel), `ui.zoom {x,y,factor,steps?}` (pinch)
//! - `ui.key {key, cmd?, shift?, alt?, ctrl?}`, `ui.text {text}`
//! - `ui.screenshot {path?}` (PNG; base64 when no path), `ui.set {...UiState fields}` (person-only)
//! - `app.quit`
//! - `agent.folders`: the folders an agent's requests may open and save files in (`crate::agents`)
//!
//! An agent's request (through the shared agent link, `crate::agents`) runs inside its
//! agent folders: every file its commands read or write goes through the engine's folder checks
//! (`soundcraft_engine::file_access`), and so does what the input it queues runs until a UI pass
//! has applied it. A screenshot path is checked before the capture, and again when the capture writes it
//! after the frame, under the same folders.
//!
//! Scripted-input methods reply only after a UI pass applied their events, and later requests wait
//! behind that gesture. The connection's one-request-at-a-time reply order therefore also orders an
//! inspect, command or screenshot after the gesture it follows.

use crate::SoundApp;
use crate::capture::CaptureSlot;
use craft_ui::runtime::windows::WindowHost;
use serde_json::{Value, json};
use soundcraft_engine::file_access::{self, AutomationRoots};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use web_time::Instant;

pub struct ControlRequest {
    pub method: String,
    pub params: Value,
    pub reply: Sender<Value>,
    /// An agent's request through the shared agent link (`crate::agents`): what it may
    /// do. `None` for the person's own channel (`--control`).
    pub agent: Option<Arc<AgentScope>>,
    wave_request: Option<(Option<u64>, Arc<std::sync::atomic::AtomicBool>, web_time::Instant)>,
}

/// What an agent's requests may do in the open window: the files they, and the input they queue
/// while it is applied, read and write stay inside `roots` (the agent folders, checked as a
/// headless agent session checks them).
pub struct AgentScope {
    pub roots: Arc<AutomationRoots>,
    /// The `agent_folders` answer: the folders the requests may use.
    pub folders: Value,
}

/// The control method `soundcraft-cli mcp`'s `agent_folders` tool calls.
pub const AGENT_FOLDERS_METHOD: &str = "agent.folders";

/// UI commands an agent's request may not run. `ui.set` patches fields that later drive file
/// reads outside the command's folder checks; `ui.agent_settings` controls the agent folders.
const NOT_FOR_AGENTS: &[&str] = &["ui.agent_settings", "ui.set"];

fn revision_key() -> egui::Id {
    egui::Id::unique("soundcraft.control.document_revision")
}
pub fn publish_revision(app: &SoundApp, ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(revision_key(), app.engine.waveform_revision()));
}

impl ControlRequest {
    /// Bind personal-channel waveform work to the last observed document revision.
    /// The UI and a queued timeout compete for one admission, never both.
    pub fn bind_waveform(&mut self, ctx: &egui::Context) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        let waveform = match self.method.as_str() {
            "engine.execute" | "command" => self
                .params
                .get("command")
                .or_else(|| self.params.get("id"))
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with("clip.wave") || id.starts_with("file.wave") || id == "window.waveform_editor"),
            "ui.menu.invoke" => self.params.get("id").and_then(Value::as_str).map_or_else(
                || {
                    self.params
                        .get("path")
                        .and_then(Value::as_str)
                        .and_then(|path| soundcraft_engine::catalog::implemented_by(path, &crate::menus::ui_aliases()))
                        .as_deref()
                        == Some("window.waveform_editor")
                },
                |id| id == "window.waveform_editor",
            ),
            _ => false,
        };
        if !waveform {
            return None;
        }
        let pending = Arc::new(std::sync::atomic::AtomicBool::new(true));
        self.wave_request = Some((ctx.data(|d| d.get_temp::<u64>(revision_key())), pending.clone(), web_time::Instant::now()));
        Some(pending)
    }

    pub fn new(method: impl Into<String>, params: Value) -> (Self, Receiver<Value>) {
        let (tx, rx) = channel();
        (ControlRequest { method: method.into(), params, reply: tx, agent: None, wave_request: None }, rx)
    }

    /// An agent's request answered on `reply`, which may do what `scope` allows.
    pub fn for_agent(method: String, params: Value, reply: Sender<Value>, scope: Arc<AgentScope>) -> Self {
        ControlRequest { method, params, reply, agent: Some(scope), wave_request: None }
    }
}

/// The `agent_folders` answer on the person's own channel (`--control`), which isn't confined.
fn unrestricted_folders() -> Value {
    json!({
        "read_folder": null,
        "write_folder": null,
        "unrestricted": true,
        "note": "This channel was opened with --control: its file commands open and save anywhere the user can, except that on Windows a network or device path is refused from its text.",
    })
}

/// An agent's request that names a file to write or a command it may not run: `Err` says why.
/// `ui.screenshot` writes its file after the frame, outside the request, so its path is checked
/// here; the other methods' files go through the engine's checks while the request runs.
fn agent_refuses(method: &str, p: &Value, scope: &AgentScope) -> Result<(), String> {
    let command = match method {
        "ui.set" => Some("ui.set".to_string()),
        "engine.execute" | "command" => p.get("command").or_else(|| p.get("id")).and_then(Value::as_str).map(str::to_string),
        "ui.menu.invoke" => p.get("id").and_then(Value::as_str).map(str::to_string).or_else(|| {
            let path = p.get("path").and_then(Value::as_str)?;
            soundcraft_engine::catalog::implemented_by(path, &crate::menus::ui_aliases())
        }),
        _ => None,
    };
    if let Some(id) = command.filter(|id| NOT_FOR_AGENTS.contains(&id.as_str())) {
        let reason = if id == "ui.set" {
            "can change UI paths outside the agent's folder confinement; only the person may set UI state"
        } else {
            "changes what agents may do; only the person can change it, in Preferences › AI Agents"
        };
        return Err(format!("`{id}` {reason}"));
    }
    if method == "ui.screenshot"
        && let Some(path) = p.get("path").and_then(Value::as_str)
    {
        scope.roots.check(path, file_access::Access::Write)?;
    }
    Ok(())
}

/// One admitted `ui.screenshot` request. The app owns the strong completion slot; the callback the
/// renderer receives holds only a weak reference to it (see `crate::capture`).
pub(crate) struct PendingShot {
    token: u64,
    /// Taken once the single reply (success, timeout, cancellation or failure) was sent.
    reply: Option<Sender<Value>>,
    path: Option<String>,
    /// The roots the request ran under (an agent's folders), in force again when the file is
    /// written after the frame.
    roots: Option<Arc<AutomationRoots>>,
    agent: bool,
    /// Geometry the request was admitted with; a change before completion cancels and retries.
    geometry: CaptureGeometry,
    /// Session identity at admission. A different document never receives these pixels.
    document: u64,
    deadline: Instant,
    retries: u32,
    /// Bytes the captured RGBA image may occupy while it is pending or completed but undrained.
    image_bytes: usize,
    /// Worst-case encode peak reserved for this request (image, PNG buffer and base64 string).
    reserved_bytes: usize,
    slot: Option<CaptureSlot>,
    issued: bool,
}

impl PendingShot {
    /// Send the single reply if it has not been taken; later completions are ignored.
    fn reply(&mut self, v: Value) {
        if let Some(tx) = self.reply.take() {
            let _ = tx.send(v);
        }
    }

    /// Release the capture slot and send one error reply.
    fn fail(&mut self, e: impl std::fmt::Display) {
        self.slot = None;
        self.reply(err(e));
    }
}

/// The viewport geometry a screenshot is bound to. Captured from the host's raw input for every
/// host frame (including logic-only ticks), so a hidden resize is seen without a stale UI input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CaptureGeometry {
    pub points: egui::Vec2,
    pub pixels_per_point: f32,
    pub max_texture_side: usize,
    pub focused: bool,
}

impl CaptureGeometry {
    /// Geometry from a host raw-input frame, or `None` when the viewport has no finite, positive size. A missing
    /// texture limit falls back to the last one egui saw instead of inventing a smaller cap.
    pub(crate) fn from_raw(ctx: &egui::Context, raw: &egui::RawInput) -> Option<Self> {
        let viewport = raw.viewports.get(&raw.viewport_id);
        let points = viewport.and_then(|v| v.inner_rect).or(raw.screen_rect)?.size();
        if !(points.x.is_finite() && points.y.is_finite()) || points.x <= 0.0 || points.y <= 0.0 {
            return None;
        }
        let native = viewport.and_then(|v| v.native_pixels_per_point).unwrap_or(1.0);
        Some(Self {
            points,
            pixels_per_point: (native * ctx.zoom_factor()).max(0.01),
            // A host that omits the limit still has it in the last input egui interpreted; using the
            // context value avoids inventing a 2048 cap that would reject a larger valid surface.
            max_texture_side: raw.max_texture_side.unwrap_or_else(|| ctx.input(|i| i.max_texture_side)),
            focused: raw.focused,
        })
    }

    /// Geometry from the context's current viewport, used outside a raw-input frame with the same scaling and
    /// texture-limit rules.
    pub(crate) fn from_context(ctx: &egui::Context) -> Self {
        let viewport = ctx.input(|i| i.viewport().clone());
        let points = viewport.inner_rect.map_or_else(|| ctx.viewport_rect().size(), |r| r.size());
        let native = viewport.native_pixels_per_point.unwrap_or(1.0);
        Self {
            points,
            pixels_per_point: (native * ctx.zoom_factor()).max(0.01),
            max_texture_side: ctx.input(|i| i.max_texture_side),
            focused: ctx.input(|i| i.focused),
        }
    }

    /// The physical pixel size the capture is expected to have: the viewport points at the current
    /// scale, clamped by the renderer's texture limit, with checked arithmetic.
    fn expected_size(self) -> Option<[usize; 2]> {
        let side = self.max_texture_side.max(1);
        let axis = |points: f32| -> Option<usize> {
            let px = (points * self.pixels_per_point).round();
            if !px.is_finite() || px <= 0.0 {
                return None;
            }
            Some((px as usize).min(side))
        };
        Some([axis(self.points.x)?, axis(self.points.y)?])
    }

    /// Bytes for the captured RGBA image at the expected size, with checked arithmetic.
    fn reserved_bytes(self) -> Option<usize> {
        let [w, h] = self.expected_size()?;
        w.checked_mul(h)?.checked_mul(std::mem::size_of::<egui::Color32>())
    }

    /// The worst-case memory needed to encode this image, not just to hold its pixels.
    ///
    /// Encoding builds a raw RGBA copy and a PNG buffer while the captured image is still alive;
    /// the base64 reply form then keeps the PNG and builds its 4/3-size text. Reserving only the
    /// image made the documented aggregate a retained-image budget rather than a peak bound.
    fn encode_peak_bytes(self, base64_reply: bool) -> Option<usize> {
        let image = self.reserved_bytes()?;
        let [_, height] = self.expected_size()?;
        // PNG adds one filter byte per row and chunk/frame overhead; this also allows for a
        // worst-case incompressible deflate stream (stored blocks are far below 1/16 expansion).
        let png = image.checked_add(image / 16)?.checked_add(height)?.checked_add(4096)?;
        let png_phase = image.checked_add(image)?.checked_add(png)?;
        if base64_reply {
            let b64 = png.div_ceil(3).checked_mul(4)?;
            let b64_phase = image.checked_add(png)?.checked_add(b64)?;
            Some(png_phase.max(b64_phase))
        } else {
            Some(png_phase)
        }
    }

    /// The most bytes an image [`check_image`] accepts for this geometry: one pixel larger on each
    /// axis, the same tolerance the dimension check uses. Reserving the exact size but rejecting an
    /// image the staleness rule accepts would fail a legitimate DPI/surface rounding by one pixel.
    fn tolerated_bytes(self) -> Option<usize> {
        let [w, h] = self.expected_size()?;
        w.checked_add(1)?.checked_mul(h.checked_add(1)?)?.checked_mul(std::mem::size_of::<egui::Color32>())
    }
}

/// Why a completed image is rejected. A stale image, or one whose dimensions no longer match the
/// current viewport, is retried; a malformed image for the current geometry is reported.
enum ImageProblem {
    Stale,
    Malformed(String),
}

/// The smallest uniform scale a returned image may have relative to the capture-time viewport
/// before it is treated as truncated rather than a legitimately reduced `surface_fit` surface.
/// The expected size is already clamped by `max_texture_side`, so a real surface stays near it;
/// this only rejects a partial read (a 1x1 or 2x1 image of a normal window is far below it).
const MIN_CAPTURE_SCALE: f32 = 0.1;

/// Whether the returned pixels belong to this request's logical viewport. `surface_fit` may render a
/// smaller surface than the window, so a uniformly reduced image is accepted: the effective scale
/// is derived from the image and the capture-time logical size instead of requiring an exact match.
fn check_image(img: &egui::ColorImage, expected: [usize; 2]) -> Result<(), ImageProblem> {
    let [w, h] = img.size;
    if w == 0 || h == 0 {
        return Err(ImageProblem::Malformed("screenshot has zero size".into()));
    }
    let pixels = w.checked_mul(h).ok_or_else(|| ImageProblem::Malformed("screenshot dimensions overflow".into()))?;
    if img.pixels.len() != pixels {
        return Err(ImageProblem::Malformed("screenshot pixel count does not match its dimensions".into()));
    }
    let (ew, eh) = (expected[0].max(1), expected[1].max(1));
    if w > ew + 1 || h > eh + 1 {
        return Err(ImageProblem::Stale);
    }
    let scale_x = w as f32 / ew as f32;
    let scale_y = h as f32 / eh as f32;
    if (scale_x - scale_y).abs() > 0.02 {
        return Err(ImageProblem::Stale);
    }
    // A 1x1 or otherwise truncated read has a plausible aspect ratio but is not a screenshot of the
    // viewport; it must not be written and replied as a successful capture.
    if scale_x < MIN_CAPTURE_SCALE || scale_y < MIN_CAPTURE_SCALE {
        return Err(ImageProblem::Malformed(format!("screenshot is much smaller than its {ew}x{eh} viewport")));
    }
    Ok(())
}

/// Re-reserve a changed window's image size, rejecting a growth past the per-image or aggregate
/// bound. `others` is the bytes reserved by the other outstanding requests.
fn rebudget(shot: &mut PendingShot, geometry: CaptureGeometry, others: usize) -> Result<(), String> {
    let Some(image_bytes) = geometry.reserved_bytes() else {
        return Err("screenshot unavailable: the window has no capturable size yet".into());
    };
    if image_bytes > MAX_SHOT_BYTES {
        return Err(format!("screenshot too large: {image_bytes} bytes over the {MAX_SHOT_BYTES}-byte per-image limit"));
    }
    let Some(bytes) = geometry.encode_peak_bytes(shot.path.is_none()) else {
        return Err("screenshot unavailable: the window has no capturable size yet".into());
    };
    let total = others.saturating_add(bytes);
    if total > MAX_SHOT_TOTAL_BYTES {
        return Err(format!("screenshot too large: {total} bytes of encoding peak over the {MAX_SHOT_TOTAL_BYTES}-byte budget"));
    }
    shot.image_bytes = image_bytes;
    shot.reserved_bytes = bytes;
    Ok(())
}

const MAX_PENDING_SHOTS: usize = 8;
const MAX_IN_FLIGHT_SHOTS: usize = 4;
const MAX_SHOT_BYTES: usize = 64 << 20;
const MAX_SHOT_TOTAL_BYTES: usize = 192 << 20;
/// A scripted gesture gets this long to reach a UI pass before its request chain is canceled.
const GESTURE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const MAX_SHOT_RETRIES: u32 = 2;
const SHOT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
/// The most scripted events one client may leave waiting for the UI. A drag or scroll request is
/// at most a few hundred events (its `steps` are capped), so this is far above a real gesture and
/// still keeps a client that outruns the UI from growing the queue without bound.
const MAX_SYNTHETIC_EVENTS: usize = 4096;
/// The most text one `ui.text` request may type. Input-derived strings are otherwise bounded only
/// by the transport's ~96 MiB request-line limit.
const MAX_CONTROL_TEXT_BYTES: usize = 64 << 10;
/// The most bytes a screenshot output path may hold; a path is copied into the pending request.
const MAX_SHOT_PATH_BYTES: usize = 4096;

/// Queue scripted input, refusing a request that would grow the pending event queue past
/// [`MAX_SYNTHETIC_EVENTS`]. Each request is small; the cap bounds a client that sends many.
fn queue_synthetic(app: &mut SoundApp, reply: Sender<Value>, response: Value, events: impl IntoIterator<Item = egui::Event>) -> Result<(), String> {
    let events: Vec<egui::Event> = events.into_iter().collect();
    if app.synthetic.len().saturating_add(events.len()) > MAX_SYNTHETIC_EVENTS {
        return Err(format!("synthetic input queue full: at most {MAX_SYNTHETIC_EVENTS} events may wait"));
    }
    app.gesture_acks.push_back(GestureAck { remaining: events.len(), deadline: app.clock_now() + GESTURE_TIMEOUT, reply: Some(reply), response });
    app.synthetic.extend(events);
    Ok(())
}

/// Queue a gesture and return no immediate reply: [`synthetic_delivered`] sends the result once
/// a UI pass has applied every event. Only a queue-bound refusal replies here.
fn queue_reply(app: &mut SoundApp, req: &ControlRequest, events: Vec<egui::Event>, response: Value) -> Option<Value> {
    match queue_synthetic(app, req.reply.clone(), ok(response), events) {
        Ok(()) => None,
        Err(e) => Some(err(e)),
    }
}

/// A gesture's reply is held until a UI pass has applied all of its events. This is the ordering
/// barrier for the control channel: the connection thread sends one request at a time, so nothing
/// that follows a click/key/text (inspect, engine command or screenshot) can be admitted before
/// the gesture changed the UI.
pub(crate) struct GestureAck {
    remaining: usize,
    deadline: Instant,
    reply: Option<Sender<Value>>,
    response: Value,
}

/// A `ui.key` request whose reply waits for the framework's injected input to run: the runtime owns the key's path
/// (it takes keys such as Escape out of egui's event list), so only its own idle signal says the key was delivered.
pub(crate) struct InjectedAck {
    deadline: Instant,
    reply: Option<Sender<Value>>,
    response: Value,
}

/// True while a scripted gesture has events waiting or an applied batch still needs acknowledging.
pub(crate) fn gesture_pending(app: &SoundApp) -> bool {
    !app.gesture_acks.is_empty() || !app.synthetic.is_empty() || app.synthetic_batch.is_some() || !app.injected_acks.is_empty()
}

/// Reply to every queued `ui.key` once the framework's injected input has run, asked at the end of the pass that ran
/// the key (a pass egui repeats does not count).
pub(crate) fn injected_settled(app: &mut SoundApp, ctx: &egui::Context) {
    if app.injected_acks.is_empty() || !WindowHost::of(ctx).injected_idle_at_pass_end() {
        return;
    }
    for mut ack in std::mem::take(&mut app.injected_acks) {
        if let Some(tx) = ack.reply.take() {
            let _ = tx.send(ack.response);
        }
    }
    // The next request queued behind this key needs a logic tick to be drained now that the barrier is gone.
    ctx.request_repaint();
}

/// Count one delivered batch against the front gesture. Batches never straddle requests (a key
/// press/release pair is taken together), so the first unfinished gesture owns it.
pub(crate) fn synthetic_delivered(app: &mut SoundApp, delivered: usize) {
    let mut left = delivered;
    while left > 0 {
        let Some(front) = app.gesture_acks.front_mut() else { break };
        let take = front.remaining.min(left);
        front.remaining -= take;
        left -= take;
        if front.remaining == 0 {
            if let Some(mut ack) = app.gesture_acks.pop_front()
                && let Some(tx) = ack.reply.take()
            {
                let _ = tx.send(ack.response);
            }
        } else {
            break;
        }
    }
}

/// A gesture that cannot reach a UI pass (a host that never paints) must not wedge every later
/// control request. Cancel the whole pending gesture chain: FIFO means no later request can run
/// while an earlier undelivered click is still waiting.
pub(crate) fn expire_gestures(app: &mut SoundApp, ctx: &egui::Context) {
    let now = app.clock_now();
    if app.injected_acks.iter().any(|ack| now >= ack.deadline) {
        // A timed-out request is abandoned, not retargeted: `withdraw_injected` keeps keys and text
        // queued for the current focus. `end_injection` drops everything still queued or in flight
        // and queues the release of any key, button or modifier a delivered press still holds, so a
        // tap cut between its press and release does not leave the key down.
        WindowHost::of(ctx).end_injection();
        for mut ack in std::mem::take(&mut app.injected_acks) {
            if let Some(tx) = ack.reply.take() {
                let _ = tx.send(err("synthetic input was not delivered"));
            }
        }
    }
    if !app.gesture_acks.iter().any(|ack| now >= ack.deadline) {
        return;
    }
    // The click's UI pass already ran. Only the deferred Spot dialog
    // is cancelled here. Do not invite a retry of an applied selection.
    let mut spot_applied = ctx.data_mut(|d| {
        if d.remove_temp::<usize>(egui::Id::unique("audio_spot_delivery")).is_some() {
            d.remove::<(f64, u64, u64)>(egui::Id::unique("audio_spot"));
            true
        } else {
            false
        }
    });
    // A batch that the hook already appended to a pass may still be sitting in that pass's
    // `InputState`. Mark it so `ui` drops it before shortcuts or widgets dispatch it.
    if !app.injected_events.is_empty() {
        let scroll = app
            .synthetic_batch
            .as_ref()
            .is_some_and(|batch| batch.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. } | egui::Event::Zoom(_))));
        let keys = app.synthetic_batch.as_ref().is_some_and(|batch| {
            batch
                .iter()
                .any(|e| matches!(e, egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_)))
        });
        if scroll {
            // Removing a wheel/zoom event alone would leave egui's per-pass aggregates and its
            // frame-to-frame wheel smoothing carrying the expired gesture. `ui` replays the host
            // input from the pre-injection state instead.
            app.cancel_synthetic_scroll = app.input_before_scroll.is_some();
        } else if keys {
            app.cancel_synthetic_keys = true;
        }
    }
    app.synthetic.clear();
    app.synthetic_batch = None;
    if std::mem::take(&mut app.synthetic_pointer_active) {
        // A consumed press cannot just lose its queued release: egui would remain down. A
        // synthetic release is also wrong (it may click/drop), so cancel before the next input
        // pass. Drop app-owned drag previews now, before drive_drag can commit one on !any_down.
        app.cancel_synthetic_pointer = true;
        app.pointer_down = false;
        app.gesture = None;
    }
    for mut ack in std::mem::take(&mut app.gesture_acks) {
        let message = if std::mem::take(&mut spot_applied) {
            "Spot click was delivered but the dialog timed out. Inspect the selection before retrying."
        } else {
            "synthetic input was not delivered"
        };
        if let Some(tx) = ack.reply.take() {
            let _ = tx.send(err(message));
        }
    }
}

fn inspect_for_control(app: &SoundApp, ctx: &egui::Context, scoped: bool) -> Value {
    let mut v = app.inspect(ctx);
    // Older layouts can still carry status text from an earlier operation.
    if scoped && let Some(configs) = v.pointer_mut("/ui/configurations").and_then(Value::as_array_mut) {
        for config in configs {
            if let Some(status) = config.pointer_mut("/1/status") {
                *status = json!("");
            }
        }
    }
    if scoped {
        for path in ["/status", "/ui/status", "/ui/announcement"] {
            if let Some(field) = v.pointer_mut(path)
                && field.as_str().is_some_and(|s| local_report(app, s))
            {
                *field = json!("");
            }
        }
    }
    v
}

fn ok(v: Value) -> Value {
    json!({"ok": true, "result": v})
}

fn err(e: impl std::fmt::Display) -> Value {
    json!({"ok": false, "error": e.to_string()})
}

/// Run at most 65 queued control requests on the UI thread, stopping while a scripted gesture is undelivered so later
/// requests observe its result. A panicking handler still gets one error reply.
pub fn drain(app: &mut SoundApp, ctx: &egui::Context) {
    // The launcher's switch and the agent settings: the agents channel starts, moves or stops.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(agents) = app.agents.as_mut() {
        agents.sync(&WindowHost::of(ctx));
    }
    if app.control_rx.is_some() {
        publish_revision(app, ctx);
    }
    let rx = app.control_rx.take();
    let mut n = 0;
    loop {
        // Do not let a request behind an undelivered gesture observe or mutate the state the
        // gesture is about to change. The request stays in the bounded transport queue.
        if gesture_pending(app) {
            break;
        }
        let req = match rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            Some(req) => req,
            None => match next_agent_request(app) {
                Some(req) => req,
                None => break,
            },
        };
        n += 1;
        run_request(app, ctx, &req);
        if n > 64 {
            break;
        }
    }
    app.control_rx = rx;
    if n > 0 {
        ctx.request_repaint();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn next_agent_request(app: &mut SoundApp) -> Option<ControlRequest> {
    app.agents.as_mut()?.next_request()
}

#[cfg(target_arch = "wasm32")]
fn next_agent_request(_: &mut SoundApp) -> Option<ControlRequest> {
    None
}

/// Run one request and send its reply, unless it replies later. An agent's request runs inside its
/// agent folders, and input it queues keeps them until a UI pass has applied it. A request on the
/// person's own channel (`--control`) is not confined: it may reach any file the person can, except
/// a path written as a network or device path ([`AutomationRoots::local`], which lists what that
/// check can't see, such as a mapped drive).
pub(crate) fn run_request(app: &mut SoundApp, ctx: &egui::Context, req: &ControlRequest) {
    if let Some((revision, pending, queued)) = &req.wave_request
        && ((cfg!(target_arch = "wasm32") && queued.elapsed().as_secs() >= 29)
            || *revision != Some(app.engine.waveform_revision())
            || !pending.swap(false, std::sync::atomic::Ordering::AcqRel))
    {
        let _ = req.reply.send(err("Waveform request expired or the document changed. Inspect it again."));
        return;
    }
    let agent_roots = req.agent.as_ref().map(|scope| scope.roots.clone());
    let roots = Some(agent_roots.clone().unwrap_or_else(AutomationRoots::local));
    // A handler that panics must not take the receiver with it: the UI pass catches the panic
    // one level up, and a dead control channel afterwards would be a second failure.
    app.remote_request = true;
    let outcome = file_access::confine(roots.as_ref(), || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(app, ctx, req))));
    app.remote_request = false;
    publish_revision(app, ctx);
    if gesture_pending(app) {
        app.agent_input_roots = roots;
    }
    match outcome {
        Ok(Some(v)) => {
            let _ = req.reply.send(v);
        }
        Ok(None) => {}
        Err(_) => {
            let _ = req.reply.send(err("control request failed"));
        }
    }
}

fn key_from(name: &str) -> Option<egui::Key> {
    egui::Key::from_name(name).or(match name.to_ascii_lowercase().as_str() {
        "space" => Some(egui::Key::Space),
        "enter" | "return" => Some(egui::Key::Enter),
        "escape" | "esc" => Some(egui::Key::Escape),
        "tab" => Some(egui::Key::Tab),
        "home" => Some(egui::Key::Home),
        "end" => Some(egui::Key::End),
        "=" => Some(egui::Key::Equals),
        _ => None,
    })
}

fn mods(p: &Value) -> egui::Modifiers {
    let b = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(false);
    let cmd = b("cmd") || b("command");
    egui::Modifiers {
        alt: b("alt"),
        ctrl: b("ctrl") || (cmd && !cfg!(target_os = "macos")),
        shift: b("shift"),
        mac_cmd: cmd && cfg!(target_os = "macos"),
        command: cmd,
    }
}

/// List engine commands plus UI commands, applying the same case-insensitive id/label filter to both.
fn command_list(app: &mut SoundApp, p: &Value) -> Value {
    let mut list = match app.engine.execute("engine.commands", p) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    // Same predicate as the engine's `engine.commands`: id or label substring, ASCII case-insensitive.
    let filter = p.get("filter").and_then(Value::as_str).map(str::to_ascii_lowercase);
    let matches =
        |id: &str, label: &str| filter.as_deref().is_none_or(|f| id.to_ascii_lowercase().contains(f) || label.to_ascii_lowercase().contains(f));
    if let Some(arr) = list.as_array_mut() {
        for (id, label, path, sc) in crate::menus::UI_COMMANDS.iter().filter(|c| matches(c.0, c.1)) {
            arr.push(json!({"id": id, "label": label, "menu": path, "shortcut": sc, "enabled": true, "params": crate::plugin_windows::params_doc(id).unwrap_or("{}")}));
        }
    }
    ok(list)
}

/// Dispatch one control method to commands, inspection, menus or queued scripted input. Methods that need a UI pass
/// return `None` and reply later; everything else returns the reply for [`drain`] to send.
fn handle(app: &mut SoundApp, ctx: &egui::Context, req: &ControlRequest) -> Option<Value> {
    if req.method == AGENT_FOLDERS_METHOD {
        return Some(ok(req.agent.as_ref().map_or_else(unrestricted_folders, |scope| scope.folders.clone())));
    }
    if let Some(scope) = &req.agent
        && let Err(e) = agent_refuses(&req.method, &req.params, scope)
    {
        return Some(err(e));
    }
    if req.agent.is_some() && app.wave_editor.is_some() && matches!(req.method.as_str(), "ui.key" | "ui.text") {
        return Some(err("Use a revision-bound command while the waveform editor is open"));
    }
    let p = &req.params;
    let f = |k: &str| p.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32;
    let pos = egui::pos2(f("x"), f("y"));
    if req.agent.is_some() && app.wave_editor.is_some() && matches!(req.method.as_str(), "ui.move" | "ui.click" | "ui.drag" | "ui.scroll" | "ui.zoom")
    {
        let end = if req.method == "ui.drag" { egui::pos2(f("to_x"), f("to_y")) } else { pos };
        let touches = |r: egui::Rect| {
            let (mut enter, mut exit) = (0f32, 1f32);
            for (a, b, lo, hi) in [(pos.x, end.x, r.left(), r.right()), (pos.y, end.y, r.top(), r.bottom())] {
                if a == b {
                    if a < lo || a > hi {
                        return false;
                    }
                    continue;
                }
                let (x, y) = ((lo - a) / (b - a), (hi - a) / (b - a));
                enter = enter.max(x.min(y));
                exit = exit.min(x.max(y));
            }
            enter <= exit
        };
        let windows = [egui::Id::unique("waveform_editor"), egui::Id::unique("wave-studio")];
        if ctx.memory(|m| m.area_rect(windows[0]).is_none() || windows.into_iter().any(|id| m.area_rect(id).is_some_and(&touches))) {
            return Some(err("Use a waveform command or operate the editor locally"));
        }
    }
    let steps = p.get("steps").and_then(Value::as_u64).unwrap_or(8).clamp(1, 200);
    Some(match req.method.as_str() {
        "engine.execute" | "command" => {
            let id = p.get("command").or_else(|| p.get("id")).and_then(Value::as_str).unwrap_or("");
            let params = p.get("params").cloned().unwrap_or(json!({}));
            if id == "window.waveform_editor" && req.agent.is_some() {
                return Some(err("Open the waveform editor locally"));
            }
            if id == "file.wave_batch" && params["clips"].as_array().is_some_and(|ids| ids.len() > 128) {
                return Some(err("Select 1 to 128 clips"));
            }
            if id == "file.wave_batch"
                && req.agent.is_some()
                && params["clips"].as_array().is_some_and(|ids| soundcraft_engine::cmd::waveform::batch::exceeds_budget(app.engine.session(), ids))
            {
                return Some(err("Analyze smaller groups of clips"));
            }
            if (cfg!(target_arch = "wasm32") || req.agent.is_some() || params.get("waveform_revision").is_some())
                && (id.starts_with("clip.wave") || id.starts_with("file.wave") || id == "window.waveform_editor")
                && params["waveform_revision"].as_u64() != Some(app.engine.waveform_revision())
            {
                return Some(err("Inspect the session again and include waveform_revision in command params"));
            }
            let uses_worker = matches!(id, "clip.wave_process" | "clip.wave_analyze")
                || (id == "clip.wave_stems" && matches!(params["backend"].as_str(), Some("demucs" | "extended")));
            if uses_worker && (req.agent.is_some() || std::env::var("SOUNDCRAFT_CONTROL_AUDIO_WORKERS").as_deref() != Ok("1")) {
                return Some(err("Start audio processors in the local editor or explicitly enable personal control workers"));
            }
            if id == "clip.wave_stems"
                && (!matches!((params["start"].as_u64(),params["end"].as_u64()),(Some(a),Some(b)) if a<b)
                    || params["whole"] == true
                    || params["end"].as_u64().unwrap_or(u64::MAX).saturating_sub(params["start"].as_u64().unwrap_or(0))
                        > u64::from(app.engine.session().sample_rate.hz()) * 30)
            {
                return Some(err(
                    "For long selections use the cancellable editor separation queue. Select up to 30 seconds with explicit bounds here.",
                ));
            }
            match app.run(id, params) {
                Ok(v) => ok(v),
                Err(e) => err(e),
            }
        }
        "engine.commands" => command_list(app, p),
        "engine.parity" => ok(crate::menus::parity()),
        "session.inspect" | "document.inspect" => {
            let mut state = soundcraft_engine::inspect::session(&app.engine, p.get("detail").and_then(Value::as_str) == Some("full"));
            state["waveform_revision"] = json!(app.engine.waveform_revision());
            ok(state)
        }
        "audio.health" => match &app.player {
            Some(player) => {
                let h = if p.get("reset").and_then(Value::as_bool) == Some(true) { player.take_health() } else { player.health() };
                ok(json!({
                    "device": player.device_name,
                    "silent": player.silent,
                    "sample_rate": player.device_rate,
                    // On the device default, the size the open stream runs at.
                    "buffer_frames": player.device_buffer.or(player.device_buffer_running),
                    "buffer_default": !player.silent && player.device_buffer.is_none(),
                    "health": h,
                }))
            }
            None => err("no audio output"),
        },
        "ui.inspect" => {
            let mut v = inspect_for_control(app, ctx, req.agent.is_some());
            v["edit_layout"] = json!(app.edit_layout);
            ok(v)
        }
        "ui.menu.list" => ok(json!(
            soundcraft_engine::catalog::catalog()
                .iter()
                .map(|e| json!({"path": e, "command": soundcraft_engine::catalog::implemented_by(e, &crate::menus::ui_aliases())}))
                .collect::<Vec<_>>()
        )),
        "ui.menu.invoke" => {
            let path = p.get("path").and_then(Value::as_str).unwrap_or("");
            let id = p
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| soundcraft_engine::catalog::implemented_by(path, &crate::menus::ui_aliases()));
            match id {
                Some(id) if id == "clip.wave_stems" => err("Use a bounded clip.wave_stems command or start separation locally"),
                Some(id) if let Some(why) = crate::menus::unavailable(&id, path) => err(why),
                Some(id) if id == "window.waveform_editor" && req.agent.is_some() => err("Open the waveform editor locally"),
                Some(id) if matches!(id.as_str(), "window.waveform_editor" | "window.close" | "window.hide_floating") => {
                    if let Err(msg) = app.run(&id, json!({})) {
                        return Some(err(msg));
                    }
                    ok(json!({"invoked": id, "dialog": app.dialogs.open_name()}))
                }
                Some(id) => {
                    if id == crate::menus::CLIP_GAIN_DIALOG_COMMAND {
                        if let Err(message) = crate::menus::invoke_clip_gain_dialog(app) {
                            return Some(err(message));
                        }
                    } else {
                        crate::menus::invoke_menu(app, &id, path);
                    }
                    ok(json!({"invoked": id, "dialog": app.dialogs.open_name()}))
                }
                None => err(format!("menu item `{path}` is not implemented yet")),
            }
        }
        "ui.set" => match app.run("ui.set", p.clone()) {
            Ok(v) => ok(v),
            Err(e) => err(e),
        },
        "ui.move" => {
            let events = vec![egui::Event::PointerMoved(pos)];
            return queue_reply(app, req, events, json!({}));
        }
        "ui.click" => {
            let button = match p.get("button").and_then(Value::as_str) {
                Some("right") | Some("secondary") => egui::PointerButton::Secondary,
                _ => egui::PointerButton::Primary,
            };
            let m = mods(p);
            let count = p.get("count").and_then(Value::as_u64).unwrap_or(1).clamp(1, 3);
            let mut events = vec![egui::Event::PointerMoved(pos)];
            for _ in 0..count {
                events.push(egui::Event::PointerButton { pos, button, pressed: true, modifiers: m });
                events.push(egui::Event::PointerButton { pos, button, pressed: false, modifiers: m });
            }
            return queue_reply(app, req, events, json!({}));
        }
        "ui.drag" => {
            let (a, b) = (pos, egui::pos2(f("to_x"), f("to_y")));
            let m = mods(p);
            let mut events = vec![
                egui::Event::PointerMoved(a),
                egui::Event::PointerButton { pos: a, button: egui::PointerButton::Primary, pressed: true, modifiers: m },
            ];
            for i in 1..=steps {
                let k = i as f32 / steps as f32;
                events.push(egui::Event::PointerMoved(a + (b - a) * k));
            }
            events.push(egui::Event::PointerButton { pos: b, button: egui::PointerButton::Primary, pressed: false, modifiers: m });
            return queue_reply(app, req, events, json!({}));
        }
        "ui.scroll" => {
            let line = p.get("unit").and_then(Value::as_str) == Some("line");
            let unit = if line { egui::MouseWheelUnit::Line } else { egui::MouseWheelUnit::Point };
            let d = |k: &str| f(k).clamp(-100_000.0, 100_000.0) / steps as f32;
            let (delta, modifiers) = (egui::vec2(d("dx"), d("dy")), mods(p));
            let source = if line { egui::MouseWheelSource::Wheel } else { egui::MouseWheelSource::Trackpad };
            let wheel = |phase, delta| egui::Event::MouseWheel { unit, delta, phase, source, modifiers };
            let mut events = vec![egui::Event::PointerMoved(pos)];
            events.extend((!line).then(|| wheel(egui::TouchPhase::Start, egui::Vec2::ZERO)));
            events.extend((0..steps).map(|_| wheel(egui::TouchPhase::Move, delta)));
            events.extend((!line).then(|| wheel(egui::TouchPhase::End, egui::Vec2::ZERO)));
            let source = if line { "wheel" } else { "trackpad" };
            return queue_reply(app, req, events, json!({"source": source}));
        }
        "ui.zoom" => {
            let Some(factor) = p.get("factor").and_then(Value::as_f64).filter(|v| *v > 0.0) else {
                return Some(err("ui.zoom needs a positive factor (> 1 zooms in)"));
            };
            let each = factor.clamp(1e-3, 1e3).powf(1.0 / steps as f64) as f32;
            let mut events = vec![egui::Event::PointerMoved(pos)];
            events.extend((0..steps).map(|_| egui::Event::Zoom(each)));
            return queue_reply(app, req, events, json!({}));
        }
        "ui.key" => {
            let name = p.get("key").and_then(Value::as_str).unwrap_or("");
            let Some(key) = key_from(name) else { return Some(err(format!("unknown key `{name}`"))) };
            let Some(key) = craft_keymap::Key::from_egui(key) else { return Some(err(format!("key `{name}` has no keymap key"))) };
            let mods = craft_keymap::Mods::from_egui(&mods(p), craft_keymap::egui::platform(ctx));
            // The framework's injected input carries the key through its own stages and says when it has run.
            WindowHost::of(ctx).inject_key(egui::ViewportId::ROOT, key, mods, false);
            app.injected_acks.push_back(InjectedAck {
                deadline: app.clock_now() + GESTURE_TIMEOUT,
                reply: Some(req.reply.clone()),
                response: ok(json!({})),
            });
            return None;
        }
        "ui.text" => {
            let t = p.get("text").and_then(Value::as_str).unwrap_or("");
            if t.len() > MAX_CONTROL_TEXT_BYTES {
                return Some(err(format!("ui.text is limited to {MAX_CONTROL_TEXT_BYTES} bytes")));
            }
            let events = vec![egui::Event::Text(t.to_string())];
            return queue_reply(app, req, events, json!({}));
        }
        "ui.screenshot" => match admit(app, ctx, req) {
            Ok(()) => return None,
            Err(e) => err(e),
        },
        "app.quit" if app.wait_for_master_delivery() => err(app.ui.status.clone()),
        "app.quit" => {
            app.quit_requested = true;
            ok(json!({}))
        }
        other => err(format!("unknown method `{other}`")),
    })
}

/// Admit a `ui.screenshot` request with a checked byte reservation.
///
/// The reply stays pending until [`drain_screenshots`] reports success, timeout, cancellation or a
/// failure. Admission is rejected before a capture is issued when the queue, the per-image bound or
/// the aggregate bound would be exceeded; a rejected request writes no file.
fn admit(app: &mut SoundApp, ctx: &egui::Context, req: &ControlRequest) -> Result<(), String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    if app.pending_shots.len() >= MAX_PENDING_SHOTS {
        return Err("screenshot queue full".into());
    }
    let geometry = app.capture_geometry(ctx);
    let Some(image_bytes) = geometry.reserved_bytes() else {
        return Err("screenshot unavailable: the window has no capturable size yet".into());
    };
    if image_bytes > MAX_SHOT_BYTES {
        return Err(format!("screenshot too large: {image_bytes} bytes over the {MAX_SHOT_BYTES}-byte per-image limit"));
    }
    let path = req.params.get("path").and_then(Value::as_str);
    let Some(bytes) = geometry.encode_peak_bytes(path.is_none()) else {
        return Err("screenshot unavailable: the window has no capturable size yet".into());
    };
    let reserved: usize = app.pending_shots.iter().map(|s| s.reserved_bytes).sum();
    let total = reserved.saturating_add(bytes);
    if total > MAX_SHOT_TOTAL_BYTES {
        return Err(format!("screenshot too large: {total} bytes of encoding peak over the {MAX_SHOT_TOTAL_BYTES}-byte budget"));
    }
    if path.is_some_and(|p| p.len() > MAX_SHOT_PATH_BYTES) {
        return Err(format!("screenshot path longer than {MAX_SHOT_PATH_BYTES} bytes"));
    }
    let token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    app.pending_shots.push(PendingShot {
        token,
        reply: Some(req.reply.clone()),
        path: path.map(str::to_string),
        roots: file_access::current(),
        agent: req.agent.is_some(),
        geometry,
        document: app.doc_epoch,
        deadline: app.clock_now() + SHOT_TIMEOUT,
        retries: 0,
        image_bytes,
        reserved_bytes: bytes,
        slot: None,
        issued: false,
    });
    ctx.request_repaint();
    Ok(())
}

fn local_pixels_key(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique(("soundcraft.control.local_pixels", ctx.viewport_id()))
}

/// Mark the pass that actually paints local output. A later widget can
/// replace the status or close the report before captures are issued.
pub(crate) fn local_pixels(ctx: &egui::Context) {
    let (key, pass) = (local_pixels_key(ctx), ctx.cumulative_pass_nr());
    ctx.data_mut(|d| d.insert_temp(key, pass));
}

fn local_report(app: &SoundApp, value: &str) -> bool {
    [&app.local_batch_status, &app.local_master_status].into_iter().any(|message| !message.is_empty() && value.contains(message))
}

pub(crate) fn report_pixels(app: &SoundApp, ctx: &egui::Context, message: &str) {
    if local_report(app, message) {
        local_pixels(ctx);
    }
}

pub(crate) fn status_pixels(app: &SoundApp, ctx: &egui::Context) {
    report_pixels(app, ctx, &app.ui.status);
}

/// Issue admitted screenshots from a known UI pass: after layout, with fonts ready and only when the
/// pass will not be discarded. A request is bound to the geometry and document current at issuance;
/// one-shot callbacks go to the renderer, while the app keeps the strong completion slot.
pub fn issue_screenshots(app: &mut SoundApp, ctx: &egui::Context) {
    if app.pending_shots.is_empty() {
        return;
    }
    if ctx.will_discard() {
        ctx.request_repaint();
        return;
    }
    let now = app.clock_now();
    let geometry = app.capture_geometry(ctx);
    let document = app.doc_epoch;
    let key = local_pixels_key(ctx);
    let local = ctx.data(|d| d.get_temp::<u64>(key)) == Some(ctx.cumulative_pass_nr());
    let mut in_flight = app.pending_shots.iter().filter(|s| s.issued).count();
    let mut remaining: usize = app.pending_shots.iter().map(|s| s.reserved_bytes).sum();
    let mut keep = Vec::with_capacity(app.pending_shots.len());
    for mut shot in std::mem::take(&mut app.pending_shots) {
        remaining = remaining.saturating_sub(shot.reserved_bytes);
        if shot.issued {
            keep.push(shot);
            continue;
        }
        if now >= shot.deadline {
            shot.fail("screenshot timed out");
            continue;
        }
        if shot.document != document {
            shot.fail("screenshot canceled: the session changed");
            continue;
        }
        if geometry.focused != shot.geometry.focused {
            shot.fail("screenshot canceled: focus changed");
            continue;
        }
        if local && shot.agent {
            shot.fail("screenshot unavailable: local details are visible");
            continue;
        }
        if in_flight >= MAX_IN_FLIGHT_SHOTS {
            keep.push(shot);
            continue;
        }
        if geometry != shot.geometry {
            // The window changed since admission. The retry is counted here and again only if the
            // completed image still belongs to different geometry.
            shot.retries = shot.retries.saturating_add(1);
            if shot.retries > MAX_SHOT_RETRIES {
                shot.fail("screenshot stale: the window kept changing");
                continue;
            }
            let others = keep.iter().map(|s: &PendingShot| s.reserved_bytes).sum::<usize>() + remaining;
            if let Err(e) = rebudget(&mut shot, geometry, others) {
                shot.fail(e);
                continue;
            }
            shot.geometry = geometry;
        }
        // Bound the retained image by this request's own reservation (plus the same one-pixel
        // tolerance the dimension check allows), not by the 64 MiB per-image ceiling: four small
        // requests must not each retain a full-size image and exceed the aggregate budget.
        let image_bound = shot.geometry.tolerated_bytes().unwrap_or(shot.image_bytes).min(MAX_SHOT_BYTES);
        let (slot, callback) = CaptureSlot::new(ctx, ctx.viewport_id(), image_bound);
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(callback));
        shot.slot = Some(slot);
        shot.issued = true;
        in_flight += 1;
        keep.push(shot);
    }
    app.pending_shots = keep;
    ctx.request_repaint();
}

/// Drain completed, cancelled, stale or timed-out requests. Runs in `logic`; it never writes a file
/// while holding a completion-slot lock and always sends exactly one reply per request.
pub fn drain_screenshots(app: &mut SoundApp, ctx: &egui::Context) {
    if app.pending_shots.is_empty() {
        return;
    }
    let now = app.clock_now();
    let geometry = app.capture_geometry(ctx);
    let document = app.doc_epoch;
    let mut remaining: usize = app.pending_shots.iter().map(|s| s.reserved_bytes).sum();
    let mut keep = Vec::with_capacity(app.pending_shots.len());
    for mut shot in std::mem::take(&mut app.pending_shots) {
        remaining = remaining.saturating_sub(shot.reserved_bytes);
        // The deadline is checked before any completed image is taken or written: a callback that
        // arrives too late must not create a file or a second reply.
        if now >= shot.deadline {
            shot.fail("screenshot timed out");
            continue;
        }
        if shot.document != document {
            shot.fail("screenshot canceled: the session changed");
            continue;
        }
        if geometry.focused != shot.geometry.focused {
            shot.fail("screenshot canceled: focus changed");
            continue;
        }
        let Some(slot) = shot.slot.take() else {
            keep.push(shot);
            continue;
        };
        let Some(result) = slot.take() else {
            shot.slot = Some(slot);
            keep.push(shot);
            continue;
        };
        let image = match result {
            Ok(image) => image,
            Err(e) => {
                shot.fail(e);
                continue;
            }
        };
        // The image is validated against the geometry that is current *now*, not the geometry it
        // was requested for. An image can be perfectly well-formed for the size at issuance and
        // still be stale; that is why the retry decision comes before writing or replying.
        let stale = geometry != shot.geometry || shot.geometry.expected_size().is_none();
        let expected = geometry.expected_size().unwrap_or([1, 1]);
        // The slot already enforced this issuance-time bound; check it again so a future slot
        // change cannot bypass it. A changed window is stale and retried before this matters.
        let tolerance = shot.geometry.tolerated_bytes().unwrap_or(shot.image_bytes).min(MAX_SHOT_BYTES);
        let image_bytes = image.size[0].checked_mul(image.size[1]).and_then(|p| p.checked_mul(std::mem::size_of::<egui::Color32>()));
        let problem = match image_bytes {
            None => Some(ImageProblem::Malformed("screenshot dimensions overflow".into())),
            Some(b) if b > tolerance => Some(ImageProblem::Malformed("screenshot too large: the image exceeded its reservation".into())),
            Some(_) => check_image(&image, expected).err(),
        };
        // An image rendered for earlier geometry is retried whatever its dimensions: a window that
        // grew can make an old image look truncated, and one that shrank can make it look oversized.
        // Only a bad image for the current geometry is a permanent failure.
        if stale || matches!(&problem, Some(ImageProblem::Stale)) {
            if shot.retries >= MAX_SHOT_RETRIES {
                shot.fail("screenshot stale: the window changed while it was captured");
            } else {
                let others = keep.iter().map(|s: &PendingShot| s.reserved_bytes).sum::<usize>() + remaining;
                match rebudget(&mut shot, geometry, others) {
                    Ok(()) => {
                        shot.retries = shot.retries.saturating_add(1);
                        shot.issued = false;
                        shot.geometry = geometry;
                        keep.push(shot);
                    }
                    Err(e) => shot.fail(e),
                }
            }
            continue;
        }
        if let Some(ImageProblem::Malformed(why)) = problem {
            shot.fail(why);
            continue;
        }
        let reply = file_access::confine(shot.roots.as_ref(), || encode(&image, shot.path.as_deref(), shot.token));
        shot.reply(reply);
    }
    app.pending_shots = keep;
    if !app.pending_shots.is_empty() {
        ctx.request_repaint();
    }
}

/// Whether a hidden or logic-only tick must ask the host for a UI paint so an admitted capture can
/// be issued (or a settling one collected by a later pass).
pub fn screenshots_need_paint(app: &SoundApp) -> bool {
    app.pending_shots.iter().any(|s| !s.issued)
}

/// Requests retained by the app, for tests and diagnostics.
pub fn pending_shot_count(app: &SoundApp) -> usize {
    app.pending_shots.len()
}

/// Encode a color image as PNG, rejecting an inconsistent or overflowing pixel count and reserving the raw buffer
/// fallibly.
pub fn png_bytes(img: &egui::ColorImage) -> Result<Vec<u8>, String> {
    let [w, h] = img.size;
    let pixels = w.checked_mul(h).ok_or("image dimensions overflow")?;
    let len = pixels.checked_mul(4).ok_or("image dimensions overflow")?;
    if img.pixels.len() != pixels {
        return Err("bad image size".into());
    }
    let mut raw = Vec::new();
    raw.try_reserve_exact(len).map_err(|e| format!("cannot allocate {len} bytes for the screenshot: {e}"))?;
    for c in &img.pixels {
        raw.extend_from_slice(&c.to_array());
    }
    let buf = image::RgbaImage::from_raw(u32::try_from(w).map_err(|e| e.to_string())?, u32::try_from(h).map_err(|e| e.to_string())?, raw)
        .ok_or("bad image size")?;
    let mut out = std::io::Cursor::new(Vec::new());
    buf.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Encode a completed screenshot, writing it to `path` or returning base64, and report the image size and request
/// token. The file is written as every export is (`soundcraft_engine::io::write_file`): checked against the roots in
/// force, and never through a dangling link, into a file that isn't a regular one, or a hard link.
fn encode(img: &egui::ColorImage, path: Option<&str>, token: u64) -> Value {
    let bytes = match png_bytes(img) {
        Ok(b) => b,
        Err(e) => return err(e),
    };
    match path {
        Some(p) => match soundcraft_engine::io::write_file(p, &bytes) {
            Ok(()) => ok(json!({"request": token, "path": p, "width": img.size[0], "height": img.size[1]})),
            Err(e) => err(e),
        },
        None => ok(json!({"request": token, "png_base64": base64(&bytes), "width": img.size[0], "height": img.size[1]})),
    }
}

/// Standard padded Base64 without line wrapping, shared across Craft apps.
pub use craft_mime::transfer::base64;

#[cfg(test)]
mod tests;
