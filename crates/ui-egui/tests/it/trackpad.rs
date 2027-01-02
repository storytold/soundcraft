use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_time::to_samples;
use soundcraft_ui_egui::{ControlRequest, Services, SoundApp};
use std::sync::mpsc::{Sender, channel};

struct Rig {
    ctx: egui::Context,
    app: SoundApp,
    tx: Sender<ControlRequest>,
    width: f32,
}

impl Rig {
    /// A demo app with a control channel, a chosen window width and deterministic non-kinetic scrolling for exact
    /// offset assertions.
    fn new(width: f32) -> Rig {
        let (tx, rx) = channel();
        let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default()).with_control(rx);
        let mut r = Rig { ctx: egui::Context::default(), app, tx, width };
        soundcraft_ui_egui::framework::install_headless(&r.ctx);
        // egui 0.37 scroll areas treat point wheel events as a trackpad: they rubber-band at an
        // edge and can coast after the gesture. These tests assert exact offsets, so the rig uses
        // deterministic scrolling (production keeps the kinetic feel).
        r.ctx.all_styles_mut(|s| {
            s.spacing.scroll.kinetic.decay_time = 0.0;
            s.spacing.scroll.kinetic.rubber_band = false;
        });
        r.frames(6);
        r
    }

    /// Run `n` frames as the desktop shell does: the raw-input hook with the runtime's frame input, then the app's
    /// logic and UI.
    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    /// One frame whose raw input carries the host's `events`.
    fn frame(&mut self, events: Vec<Event>) {
        let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, 900.0))), events, ..Default::default() };
        self.app.raw_input_hook(&self.ctx, &mut raw);
        self.app.before_input(&self.ctx, &raw);
        self.ctx
            .run_ui(raw, |ui| {
                self.app.logic(ui.ctx());
                self.app.ui(ui);
            })
            .textures_delta
            .clear();
    }

    fn send(&mut self, method: &str, params: Value) {
        let (req, reply) = ControlRequest::new(method, params);
        self.tx.send(req).unwrap();
        self.frames(40);
        assert_eq!(reply.try_recv().unwrap()["ok"], true, "{method}");
    }

    fn view(&self) -> (f64, i64) {
        let z = self.app.engine.session().edit.zoom;
        (z.samples_per_px, z.scroll)
    }

    fn timeline(&self) -> Rect {
        let [x0, y0, x1, y1] = self.app.edit_layout.timeline;
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    }
}

#[test]
fn swipes_and_wheels_scroll_with_the_fingers_on_one_axis_even_slowly() {
    let mut r = Rig::new(1400.0);
    let (tl, (spp, scroll)) = (r.timeline(), r.view());
    let (x, y) = (tl.center().x, tl.center().y);
    assert!(r.app.edit_layout.content_h - tl.height() > 60.0);
    r.send("ui.scroll", json!({"x": x, "y": y, "dx": -240.0, "dy": -60.0}));
    assert_eq!(r.view(), (spp, scroll + to_samples(240.0 * spp)));
    assert_eq!(r.app.edit_layout.scroll_y, 0.0);
    r.send("ui.scroll", json!({"x": x, "y": y, "dx": -30.0, "dy": -60.0}));
    assert_eq!(r.view(), (spp, scroll + to_samples(240.0 * spp)));
    assert_eq!(r.app.edit_layout.scroll_y, 60.0);
    r.send("ui.scroll", json!({"x": x, "y": y, "dy": 1.0, "unit": "line", "steps": 1}));
    assert!((r.app.edit_layout.scroll_y - 20.0).abs() < 1.0, "{}", r.app.edit_layout.scroll_y);
    r.send("ui.scroll", json!({"x": x, "y": tl.min.y - 20.0, "dx": 100_000.0}));
    assert_eq!(r.view(), (spp, 0));
    r.app.engine.execute("view.zoom_set", &json!({"samples_per_px": 0.25})).unwrap();
    let scroll_y = r.app.edit_layout.scroll_y;
    r.send("ui.scroll", json!({"x": x, "y": y, "dx": -12.0, "dy": -6.0, "steps": 24}));
    assert_eq!(r.view().1, 3);
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y);
}

#[test]
fn pinch_and_cmd_scroll_zoom_around_the_pointer_and_shift_scroll_pans() {
    let mut r = Rig::new(1400.0);
    let tl = r.timeline();
    let (x, y) = (tl.min.x + 300.0, tl.center().y);
    let under = |r: &Rig| r.view().1 as f64 + 300.0 * r.view().0;
    let (spp, at) = (r.view().0, under(&r));
    r.send("ui.zoom", json!({"x": x, "y": y, "factor": 4.0}));
    assert!((r.view().0 * 4.0 / spp - 1.0).abs() < 1e-4, "{spp} -> {}", r.view().0);
    assert!((under(&r) - at).abs() < 8.0);
    r.send("ui.scroll", json!({"x": x, "y": y, "dy": 100.0, "cmd": true}));
    assert!(r.view().0 < spp / 4.0);
    assert!((under(&r) - at).abs() < 8.0);
    let ((spp, scroll), scroll_y) = (r.view(), r.app.edit_layout.scroll_y);
    r.send("ui.scroll", json!({"x": x, "y": y, "dy": -100.0, "shift": true}));
    assert_eq!(r.view(), (spp, scroll + to_samples(100.0 * spp)));
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y);
}

#[test]
fn alt_scroll_zooms_around_the_centred_playhead_without_scrolling_tracks() {
    let mut r = Rig::new(1400.0);
    let tl = r.timeline();
    let (x, y) = (tl.min.x + 120.0, tl.center().y);
    let at = 480_000;
    r.app.engine.execute("view.zoom_set", &json!({"samples_per_px": 100.0})).unwrap();
    r.app.engine.execute("edit.select", &json!({"start": at, "end": at})).unwrap();
    r.app.engine.execute("view.scroll", &json!({"to": 400_000})).unwrap();
    r.frames(2);
    let scroll_y = r.app.edit_layout.scroll_y;
    let spp_before = r.view().0;
    let cursor_col = |r: &Rig| (at - r.view().1) as f64 / r.view().0;
    r.send("ui.scroll", json!({"x": x, "y": y, "dy": 100.0, "alt": true}));
    let spp_in = r.view().0;
    assert!(spp_in < spp_before, "Alt+scroll up should zoom in: {spp_before} -> {spp_in}");
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y, "Alt+scroll must not scroll tracks vertically");
    assert!((cursor_col(&r) - f64::from(tl.width()) * 0.5).abs() < 2.0, "playhead at {}px, expected ~{}px", cursor_col(&r), tl.width() * 0.5);
    r.send("ui.scroll", json!({"x": x, "y": y, "dy": -100.0, "alt": true}));
    let spp_out = r.view().0;
    assert!(spp_out > spp_in, "Alt+scroll down should zoom out: {spp_in} -> {spp_out}");
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y, "Alt+scroll out must not scroll tracks vertically");
    assert!((cursor_col(&r) - f64::from(tl.width()) * 0.5).abs() < 2.0, "playhead at {}px, expected ~{}px", cursor_col(&r), tl.width() * 0.5);
    r.send("ui.scroll", json!({"x": x, "y": y, "dy": -60.0}));
    assert!(r.app.edit_layout.scroll_y > scroll_y, "plain vertical scroll should work again after Alt+scroll");

    // Releasing Alt mid-gesture must keep vertical track scroll suppressed until a new gesture starts.
    let scroll_y = r.app.edit_layout.scroll_y;
    assert!(scroll_y > 0.0);
    let wheel = |phase, dy, modifiers| Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, dy),
        phase,
        source: egui::MouseWheelSource::Trackpad,
        modifiers,
    };
    r.frame(vec![Event::PointerMoved(egui::pos2(x, y)), wheel(egui::TouchPhase::Start, 20.0, Modifiers::ALT)]);
    r.frame(vec![wheel(egui::TouchPhase::Move, 40.0, Modifiers::NONE)]);
    r.frame(vec![wheel(egui::TouchPhase::End, 0.0, Modifiers::NONE)]);
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y, "releasing Alt mid-gesture must not scroll tracks vertically");
    r.frame(vec![wheel(egui::TouchPhase::Start, 0.0, Modifiers::NONE)]);
    r.frame(vec![wheel(egui::TouchPhase::Move, 40.0, Modifiers::NONE)]);
    r.frame(vec![wheel(egui::TouchPhase::End, 0.0, Modifiers::NONE)]);
    assert!(r.app.edit_layout.scroll_y < scroll_y, "a new plain-scroll gesture should scroll tracks again");

    // Pressing Shift or Command mid-gesture overrides the Alt latch and runs the normal pan/zoom path.
    r.frame(vec![Event::ModifiersChanged(Modifiers::ALT), wheel(egui::TouchPhase::Start, 0.0, Modifiers::ALT)]);
    r.frame(vec![wheel(egui::TouchPhase::Move, 10.0, Modifiers::ALT)]);
    let scroll_before = r.view().1;
    let scroll_y_before = r.app.edit_layout.scroll_y;
    r.frame(vec![Event::ModifiersChanged(Modifiers::SHIFT), wheel(egui::TouchPhase::Move, -80.0, Modifiers::SHIFT)]);
    let scroll_after_shift = r.view().1;
    assert!(
        scroll_after_shift > scroll_before,
        "Shift mid-gesture should pan horizontally: scroll {} -> {}, scroll_y {} -> {}",
        scroll_before,
        scroll_after_shift,
        scroll_y_before,
        r.app.edit_layout.scroll_y
    );
    // Releasing Shift before lifting fingers keeps horizontal panning instead of stalling.
    r.frame(vec![Event::ModifiersChanged(Modifiers::NONE), wheel(egui::TouchPhase::Move, -40.0, Modifiers::NONE)]);
    r.frame(vec![wheel(egui::TouchPhase::End, 0.0, Modifiers::NONE)]);
    assert!(
        r.view().1 > scroll_after_shift,
        "releasing Shift mid-gesture should keep panning horizontally: {} -> {}",
        scroll_after_shift,
        r.view().1
    );

    r.frame(vec![Event::ModifiersChanged(Modifiers::ALT), wheel(egui::TouchPhase::Start, 0.0, Modifiers::ALT)]);
    r.frame(vec![wheel(egui::TouchPhase::Move, 10.0, Modifiers::ALT)]);
    let spp_before_cmd = r.view().0;
    r.frame(vec![Event::ModifiersChanged(Modifiers::COMMAND), wheel(egui::TouchPhase::Move, 80.0, Modifiers::COMMAND)]);
    r.frame(vec![Event::ModifiersChanged(Modifiers::NONE), wheel(egui::TouchPhase::End, 0.0, Modifiers::NONE)]);
    assert!(r.view().0 < spp_before_cmd, "Command mid-gesture should zoom in: {} -> {}", spp_before_cmd, r.view().0);
}

/// One wheel event as the OS delivers it to the Edit window.
fn wheel(phase: egui::TouchPhase, source: egui::MouseWheelSource, dy: f32, modifiers: Modifiers) -> Event {
    Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, dy), phase, source, modifiers }
}

/// A rig with the pointer over the timeline, the tracks scrolled down and a zoom to watch.
fn zoomable() -> (Rig, Pos2, f32) {
    let mut r = Rig::new(1400.0);
    let tl = r.timeline();
    let at = pos2(tl.min.x + 120.0, tl.center().y);
    r.app.engine.execute("view.zoom_set", &json!({"samples_per_px": 100.0})).unwrap();
    r.send("ui.scroll", json!({"x": at.x, "y": at.y, "dy": -60.0}));
    let scroll_y = r.app.edit_layout.scroll_y;
    assert!(scroll_y > 0.0);
    r.frame(vec![Event::PointerMoved(at)]);
    (r, at, scroll_y)
}

/// What macOS sends after a swipe: the fingers' End, then the inertia as a Start and Moves of its own.
fn swipe_with_inertia(r: &mut Rig, held: Modifiers, at_lift: Modifiers, coasting: Modifiers) {
    use egui::{
        MouseWheelSource::{Momentum, Trackpad},
        TouchPhase::{End, Move, Start},
    };
    r.frame(vec![Event::ModifiersChanged(held), wheel(Start, Trackpad, 0.0, held)]);
    r.frame(vec![wheel(Move, Trackpad, 40.0, held)]);
    r.frame(vec![Event::ModifiersChanged(at_lift), wheel(End, Trackpad, 0.0, at_lift)]);
    r.frame(vec![Event::ModifiersChanged(coasting), wheel(Start, Momentum, 0.0, coasting)]);
    r.frame(vec![wheel(Move, Momentum, 40.0, coasting)]);
    r.frame(vec![wheel(Move, Momentum, 20.0, coasting)]);
    r.frame(vec![Event::ModifiersChanged(Modifiers::NONE), wheel(End, Momentum, 0.0, Modifiers::NONE)]);
}

#[test]
fn inertia_after_a_swipe_keeps_what_the_swipe_did_whatever_option_does_then() {
    // Option released just before the fingers lift: the inertia goes on zooming and does not scroll the tracks.
    let (mut r, _, scroll_y) = zoomable();
    let spp = r.view().0;
    swipe_with_inertia(&mut r, Modifiers::ALT, Modifiers::NONE, Modifiers::NONE);
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y, "inertia of an Option swipe must not scroll the tracks");
    assert!(r.view().0 < spp, "the swipe zooms in: {spp} -> {}", r.view().0);

    // Option pressed while a plain flick coasts: the tracks go on scrolling and the timeline does not zoom.
    let (mut r, _, scroll_y) = zoomable();
    let view = r.view();
    swipe_with_inertia(&mut r, Modifiers::NONE, Modifiers::NONE, Modifiers::ALT);
    assert!(r.app.edit_layout.scroll_y < scroll_y, "a plain flick scrolls the tracks to the end");
    assert_eq!(r.view(), view, "Option during the coast must not zoom or move the timeline");
}

#[test]
fn stepped_zoom_applies_the_real_end_delta_and_ignores_wheel_momentum() {
    use egui::{
        MouseWheelSource::{Momentum, Trackpad},
        TouchPhase::{End, Move, Start},
    };
    let (mut r, _, scroll_y) = zoomable();
    r.app.run("ui.theme.adjust", json!({"setting": "zoom_granularity", "value": "stepped"})).unwrap();
    let speed = r.ctx.options(|o| o.input_options.scroll_zoom_speed);
    let step = 1.2_f32.ln() / speed;
    let before = r.view();
    r.frame(vec![wheel(Start, Trackpad, 0.0, Modifiers::ALT)]);
    r.frame(vec![wheel(Move, Trackpad, 0.6 * step, Modifiers::ALT)]);
    assert_eq!(r.view(), before);
    r.frame(vec![wheel(End, Trackpad, 0.6 * step, Modifiers::NONE)]);
    let end = r.view();
    assert!(end.0 < before.0);

    r.frame(vec![wheel(Start, Momentum, 0.0, Modifiers::NONE), wheel(Move, Momentum, 3.0 * step, Modifiers::NONE)]);
    r.frame(vec![wheel(End, Momentum, 0.0, Modifiers::NONE)]);
    r.frames(12);
    assert_eq!(r.view(), end);
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y);
    r.frame(vec![wheel(Start, Trackpad, 0.9 * step, Modifiers::ALT)]);
    assert_eq!(r.view(), end, "the next gesture starts with no leftover magnification");
}

#[test]
fn a_stepped_command_wheel_notch_moves_immediately_and_keeps_the_pointer_anchor() {
    let (mut r, at, _) = zoomable();
    r.app.run("ui.theme.adjust", json!({"setting": "zoom_granularity", "value": "stepped"})).unwrap();
    let tl = r.timeline();
    let (speed, lines) = r.ctx.options(|o| (o.input_options.scroll_zoom_speed, o.input_options.line_scroll_speed));
    let x = f64::from(at.x - tl.min.x);
    let under_pointer = |(spp, scroll): (f64, i64)| scroll as f64 + x * spp;
    let before = r.view();
    r.frame(vec![Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, 2.1 * 1.2_f32.ln() / (speed * lines)),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::COMMAND,
    }]);
    let after = r.view();
    assert!((before.0 / after.0 - 1.2_f64.powi(2)).abs() < 0.001);
    assert!((under_pointer(before) - under_pointer(after)).abs() <= 1.0);
    r.frames(20);
    assert_eq!(r.view(), after);
}

#[test]
fn a_plain_wheel_notch_after_releasing_option_scrolls_the_tracks() {
    use egui::{MouseWheelSource::Wheel, TouchPhase::Move};
    let (mut r, _, scroll_y) = zoomable();
    let spp = r.view().0;
    r.frame(vec![Event::ModifiersChanged(Modifiers::ALT), wheel(Move, Wheel, 80.0, Modifiers::ALT)]);
    let zoomed = r.view().0;
    assert!(zoomed < spp, "Option + wheel zooms in: {spp} -> {zoomed}");
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y);
    // Option let go while the wheel is still turning: no Start or End comes, so each notch speaks for itself.
    r.frame(vec![Event::ModifiersChanged(Modifiers::NONE), wheel(Move, Wheel, 80.0, Modifiers::NONE)]);
    r.frames(10);
    assert!(r.app.edit_layout.scroll_y < scroll_y, "a plain notch scrolls the tracks");
}

#[test]
fn a_plain_wheel_notch_after_releasing_shift_scrolls_the_tracks() {
    use egui::{MouseWheelSource::Wheel, TouchPhase::Move};
    let (mut r, _, scroll_y) = zoomable();
    r.app.engine.execute("view.scroll", &json!({"to": 400_000})).unwrap();
    r.frame(vec![Event::ModifiersChanged(Modifiers::SHIFT), wheel(Move, Wheel, 80.0, Modifiers::SHIFT)]);
    r.frames(10);
    let panned = r.view().1;
    assert!(panned < 400_000, "Shift + wheel pans the timeline: {panned}");
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y);
    // Shift let go while the wheel is still turning: no Start or End comes, so each notch speaks for itself.
    r.frame(vec![Event::ModifiersChanged(Modifiers::NONE), wheel(Move, Wheel, 80.0, Modifiers::NONE)]);
    r.frames(10);
    assert!(r.app.edit_layout.scroll_y < scroll_y, "a plain notch scrolls the tracks");
    assert_eq!(r.view().1, panned, "and does not pan the timeline");
}

#[test]
fn shift_pressed_midway_through_a_vertical_swipe_pans_horizontally() {
    use egui::{
        MouseWheelSource::Trackpad,
        TouchPhase::{End, Move, Start},
    };
    let (mut r, _, scroll_y) = zoomable();
    r.app.engine.execute("view.scroll", &json!({"to": 400_000})).unwrap();
    r.frame(vec![wheel(Start, Trackpad, 0.0, Modifiers::NONE)]);
    // Long enough for the swipe to settle on the vertical axis.
    r.frame(vec![wheel(Move, Trackpad, 30.0, Modifiers::NONE)]);
    r.frame(vec![wheel(Move, Trackpad, 30.0, Modifiers::NONE)]);
    assert!(r.app.edit_layout.scroll_y < scroll_y, "the swipe scrolls the tracks");
    let (scroll_y, scroll) = (r.app.edit_layout.scroll_y, r.view().1);
    r.frame(vec![Event::ModifiersChanged(Modifiers::SHIFT), wheel(Move, Trackpad, -40.0, Modifiers::SHIFT)]);
    r.frame(vec![wheel(Move, Trackpad, -40.0, Modifiers::SHIFT)]);
    r.frame(vec![Event::ModifiersChanged(Modifiers::NONE), wheel(End, Trackpad, 0.0, Modifiers::NONE)]);
    assert!(r.view().1 > scroll, "Shift mid-swipe pans the timeline: {scroll} -> {}", r.view().1);
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y, "and no longer scrolls the tracks");
}

/// SoundCraft unbinds the runtime's pane keys, so F6 reaches its own shortcuts.
#[test]
fn f6_chooses_the_trim_tool_from_the_keyboard_and_from_the_control_channel() {
    let mut r = Rig::new(1400.0);
    let tool = |r: &Rig| r.app.engine.session().edit.tool.id().to_owned();
    let key = |pressed| Event::Key { key: Key::F6, physical_key: Some(Key::F6), pressed, repeat: false, modifiers: Modifiers::NONE };
    r.app.engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    r.frame(vec![key(true)]);
    r.frame(vec![key(false)]);
    r.frames(2);
    assert_eq!(tool(&r), "trim", "F6 from the keyboard");
    r.app.engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    r.send("ui.key", json!({"key": "F6"}));
    assert_eq!(tool(&r), "trim", "F6 from the control channel");
}

#[test]
fn alt_shift_scroll_zooms_waveforms_vertically_without_scrolling_or_panning() {
    use egui::{MouseWheelSource::Wheel, TouchPhase::Move};
    let (mut r, at, scroll_y) = zoomable();
    let view = r.view();
    r.send("ui.scroll", json!({"x": at.x, "y": at.y, "dy": 100.0, "alt": true, "shift": true}));
    let wf_in = r.app.engine.session().edit.zoom.waveform_zoom;
    assert!(wf_in > 1.2, "Alt+Shift+scroll up should zoom waveforms in: {wf_in}");
    assert_eq!(r.view(), view, "Alt+Shift+scroll must not zoom or pan horizontally");
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y, "Alt+Shift+scroll must not scroll tracks vertically");

    r.send("ui.scroll", json!({"x": at.x, "y": at.y, "dy": -100.0, "alt": true, "shift": true}));
    let wf_out = r.app.engine.session().edit.zoom.waveform_zoom;
    assert!((wf_out - 1.0).abs() < 0.05, "Alt+Shift+scroll down should return near 1.0: {wf_out}");
    assert_eq!(r.view(), view);
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y);

    // Physical Shift+wheel on macOS may transpose vertical wheel deltas onto X.
    let mods = Modifiers::ALT | Modifiers::SHIFT;
    r.frame(vec![
        Event::ModifiersChanged(mods),
        Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(80.0, 0.0), phase: Move, source: Wheel, modifiers: mods },
    ]);
    let wf_x = r.app.engine.session().edit.zoom.waveform_zoom;
    assert!(wf_x > 1.15, "Alt+Shift+scroll X-transposed delta should zoom waveforms in: {wf_x}");
    assert_eq!(r.view(), view);
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y);

    // Trackpad inertia after releasing Alt+Shift keeps zooming waveforms without scrolling tracks.
    let wf_before_swipe = r.app.engine.session().edit.zoom.waveform_zoom;
    swipe_with_inertia(&mut r, mods, Modifiers::NONE, Modifiers::NONE);
    assert!(r.app.engine.session().edit.zoom.waveform_zoom > wf_before_swipe, "inertia should keep zooming waveforms");
    assert_eq!(r.view(), view);
    assert_eq!(r.app.edit_layout.scroll_y, scroll_y);
}

#[test]
fn alt_ctrl_scroll_zooms_midi_vertically_on_mac_and_pc_modifiers() {
    use egui::{MouseWheelSource::Wheel, TouchPhase::Move};
    for (name, mods) in [
        ("mac", Modifiers { alt: true, ctrl: true, ..Modifiers::NONE }),
        ("pc", Modifiers { alt: true, ctrl: true, command: true, ..Modifiers::NONE }),
    ] {
        let (mut r, _at, scroll_y) = zoomable();
        let view = r.view();
        r.frame(vec![
            Event::ModifiersChanged(mods),
            Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, 100.0), phase: Move, source: Wheel, modifiers: mods },
        ]);
        let m_in = soundcraft_engine::midi_zoom(&r.app.engine.session().edit);
        assert!(m_in > 1.2, "{name}: Alt+Ctrl+scroll up should zoom MIDI notes in: {m_in}");
        assert_eq!(r.view(), view, "{name}: Alt+Ctrl+scroll must not zoom or pan horizontally");
        assert_eq!(r.app.edit_layout.scroll_y, scroll_y, "{name}: Alt+Ctrl+scroll must not scroll tracks vertically");

        r.frame(vec![
            Event::ModifiersChanged(mods),
            Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -100.0), phase: Move, source: Wheel, modifiers: mods },
        ]);
        let m_out = soundcraft_engine::midi_zoom(&r.app.engine.session().edit);
        assert!((m_out - 1.0).abs() < 0.05, "{name}: Alt+Ctrl+scroll down should return near 1.0: {m_out}");
        assert_eq!(r.view(), view, "{name}: horizontal view must stay unchanged");
        assert_eq!(r.app.edit_layout.scroll_y, scroll_y, "{name}: vertical scroll must stay unchanged");
    }
}

/// egui smooths a mouse wheel's notch out over the frames after it, which have no wheel event of their own.
#[test]
fn a_midi_zoom_notch_of_a_mouse_wheel_never_reaches_the_timeline() {
    use egui::{MouseWheelSource::Wheel, MouseWheelUnit::Line, TouchPhase::Move};
    for (name, command) in [("mac", false), ("pc", true)] {
        let mods = Modifiers { alt: true, ctrl: true, command, ..Modifiers::NONE };
        let (mut r, _, scroll_y) = zoomable();
        let view = r.view();
        r.frame(vec![
            Event::ModifiersChanged(mods),
            Event::MouseWheel { unit: Line, delta: vec2(0.0, 1.0), phase: Move, source: Wheel, modifiers: mods },
        ]);
        let first = soundcraft_engine::midi_zoom(&r.app.engine.session().edit);
        r.frames(20);
        assert_eq!(r.view(), view, "{name}: the notch zoomed the timeline");
        assert_eq!(r.app.edit_layout.scroll_y, scroll_y, "{name}: the notch scrolled the tracks");
        let all = soundcraft_engine::midi_zoom(&r.app.engine.session().edit);
        assert!(first > 1.0 && all > first, "{name}: the rest of the notch zooms the notes too: {first} -> {all}");
    }
}
