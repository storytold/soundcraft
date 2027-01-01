//! Window › Tuner: the note an input plays, and how far out of tune it is.
//!
//! The input callback keeps the chosen channel's latest sound for it (`Recorder::tune`) only while the window is
//! open; the pitch is found here, a few times a second.

use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, bold, contrast_ratio};
use egui::{Align2, Rect, Sense, Stroke, Ui, pos2, vec2};
use soundcraft_dsp::pitch_detect::{nearest_note, note_pitch, note_window};
use std::collections::VecDeque;

/// Closer to the note than this, in cents, is in tune.
const IN_TUNE: f64 = 3.0;
/// Seconds between two looks at the sound.
const EVERY: f64 = 0.08;
/// How long the last reading stays once no note is heard: strings are plucked, not held.
const KEEP: f64 = 1.0;
/// The median of this many readings shows, so a single wrong one doesn't.
const READINGS: usize = 5;

/// What the window has heard so far.
#[derive(Default)]
pub struct Tuner {
    sound: Vec<f32>,
    readings: VecDeque<f64>,
    looked: f64,
    heard: f64,
    /// The input's `Recorder::reroutes` when this began: the sound heard is from the device it was then.
    moves: u64,
}

/// The note shown.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Reading {
    hz: f64,
    note: i32,
    cents: f64,
}

impl Reading {
    fn name(self) -> &'static str {
        const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
        NAMES.get(self.note.rem_euclid(12) as usize).copied().unwrap_or_default()
    }

    fn verdict(self) -> &'static str {
        if self.cents.abs() <= IN_TUNE {
            text("In tune")
        } else if self.cents < 0.0 {
            text("Flat")
        } else {
            text("Sharp")
        }
    }
}

impl Tuner {
    /// Takes in the `new` sound at `now`, in seconds.
    fn hear(&mut self, new: &[f32], rate: u32, now: f64) {
        self.looked = now;
        self.sound.extend_from_slice(new);
        let window = note_window(rate);
        self.sound.drain(..self.sound.len().saturating_sub(window));
        // An input that has stopped sending has no note, whatever it sent last.
        let hz = (!new.is_empty() && self.sound.len() == window).then(|| note_pitch(&self.sound, rate)).flatten();
        if let Some(hz) = hz {
            // A new string starts afresh instead of waiting for the median to come over.
            if self.readings.back().is_some_and(|last| (hz / last).log2().abs() > 1.0 / 24.0) {
                self.readings.retain(|r| (hz / r).log2().abs() <= 1.0 / 24.0);
            }
            self.readings.push_back(hz);
            if self.readings.len() > READINGS {
                self.readings.pop_front();
            }
            self.heard = now;
        } else if now - self.heard > KEEP {
            self.readings.clear();
            // What comes after a pause isn't heard together with what came before it.
            if new.is_empty() {
                self.sound.clear();
            }
        }
    }

    fn reading(&self, a4: f64) -> Option<Reading> {
        let mut sorted: Vec<f64> = self.readings.iter().copied().collect();
        sorted.sort_by(f64::total_cmp);
        let hz = *sorted.get(sorted.len() / 2)?;
        let (note, cents) = nearest_note(hz, a4);
        Some(Reading { hz, note, cents })
    }
}

pub(super) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_tuner;
    if open {
        // Here and not in the window, which draws nothing while it is collapsed. The input keeps half a second of sound:
        // a note is missed unless the next look comes in time.
        ctx.request_repaint_after_secs(EVERY as f32);
        listen(app, ctx.input(|i| i.time));
    }
    super::windows::win(ctx, &mut open, "Tuner", vec2(320.0, 250.0), |ui| body(app, ui));
    app.ui.show_tuner = open;
    if !open {
        app.release_tuner_input();
        app.tuner = Tuner::default();
    }
}

fn listen(app: &mut SoundApp, now: f64) {
    if let Some(r) = &app.recorder {
        let channel = app.ui.tuner_input.min(r.channels.saturating_sub(1));
        let moves = r.reroutes();
        // Another channel, or an input opened anew: nothing heard before belongs to it.
        if r.tune(Some(channel)) {
            app.tuner = Tuner { moves, ..Tuner::default() };
        } else if app.tuner.moves != moves {
            // The same stream, moved to another device: the sound still queued and the readings are the old one's.
            r.take_tuned();
            app.tuner = Tuner { moves, ..Tuner::default() };
        }
        if now - app.tuner.looked >= EVERY {
            app.tuner.hear(&r.take_tuned(), r.sample_rate, now);
        }
    } else {
        app.tuner = Tuner::default();
    }
}

/// What A4 can be, in Hz.
const REFERENCE: std::ops::RangeInclusive<f64> = 400.0..=480.0;

/// What A4 is, in Hz.
fn reference(app: &SoundApp) -> f64 {
    if app.ui.tuner_a4.is_finite() { app.ui.tuner_a4.clamp(*REFERENCE.start(), *REFERENCE.end()) } else { 440.0 }
}

/// Whether the tuner can hear anything.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hearing {
    /// The input is open.
    Listening,
    /// The input opens once the output device has answered.
    Waiting,
    NoInput,
}

fn hearing(app: &SoundApp) -> Hearing {
    match (&app.recorder, &app.player) {
        (Some(_), _) => Hearing::Listening,
        (None, Some(p)) if !app.recorder_failed && p.output_pending() => Hearing::Waiting,
        // The next frame opens it.
        (None, Some(_)) if !app.recorder_failed => Hearing::Listening,
        // Without an audio output the input is never opened either.
        _ => Hearing::NoInput,
    }
}

/// Says that the input listened to is a fallback, not the one expected: its notes would be taken for that one's.
fn fallback_notice(app: &SoundApp) -> Option<String> {
    let r = app.recorder.as_ref().filter(|r| r.fell_back)?;
    Some(match app.ui.audio.input.as_deref().map(soundcraft_playback::devices::saved_by_name) {
        Some(Some(chosen)) => crate::localized_format!("Listening to “{name}”: “{chosen}” is not connected.", name = r.device_name, chosen = chosen),
        Some(None) => crate::localized_format!("Listening to “{name}”: the chosen audio input is not connected.", name = r.device_name),
        None => crate::localized_format!("Listening to “{name}”: the default audio input did not open.", name = r.device_name),
    })
}

/// `ui.tuner {input?, reference?}`: chooses the input channel, from 1, and what A4 is, in Hz, if given. Returns
/// `{open, status, input, reference, note, name, cents, hz, notice}`, what the open window shows. `status` is "closed",
/// "no input", "waiting" (for the output device, before the input can open), "hidden" (SoundCraft's window is hidden or
/// minimised, and nothing is listened to until it shows), "listening" or "heard". `note` is a MIDI number; it, the name,
/// the cents and the frequency are null unless a note is heard. `notice` is null unless another input than the expected
/// one is listened to, which it then says.
pub(crate) fn command(app: &mut SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    let given = |name: &str| p.get(name).filter(|v| !v.is_null());
    let channels = app.recorder.as_ref().map(|r| r.channels.max(1));
    let input = match given("input") {
        None => None,
        Some(v) => match v.as_u64().and_then(|n| usize::try_from(n).ok()) {
            Some(n) if n >= 1 && channels.is_none_or(|most| n <= most) => Some(n - 1),
            _ => {
                let most = channels.map(|most| format!(" to {most}")).unwrap_or_default();
                return Err(format!("ui.tuner: `input` is an input channel, a whole number from 1{most}, not {v}"));
            }
        },
    };
    let a4 = match given("reference") {
        None => None,
        Some(v) => match v.as_f64().filter(|hz| REFERENCE.contains(hz)) {
            Some(hz) => Some(hz),
            None => return Err(format!("ui.tuner: `reference` is a frequency from {} to {} Hz, not {v}", REFERENCE.start(), REFERENCE.end())),
        },
    };
    if let Some(input) = input.filter(|i| *i != app.ui.tuner_input) {
        app.ui.tuner_input = input;
        // What it has heard is another channel's.
        app.tuner = Tuner::default();
    }
    if let Some(a4) = a4 {
        app.ui.tuner_a4 = a4;
    }
    let a4 = reference(app);
    // What was heard before the window was hidden is no longer what plays.
    let r = (app.ui.show_tuner && !app.window_hidden).then(|| app.tuner.reading(a4)).flatten();
    let status = match hearing(app) {
        _ if !app.ui.show_tuner => "closed",
        _ if r.is_some() => "heard",
        Hearing::Listening if app.window_hidden => "hidden",
        Hearing::Listening => "listening",
        Hearing::Waiting => "waiting",
        Hearing::NoInput => "no input",
    };
    Ok(serde_json::json!({
        "open": app.ui.show_tuner,
        "status": status,
        "input": channels.map_or(app.ui.tuner_input, |most| app.ui.tuner_input.min(most - 1)) + 1,
        "reference": a4,
        "note": r.map(|r| r.note),
        "name": r.map(Reading::name),
        "cents": r.map(|r| r.cents),
        "hz": r.map(|r| r.hz),
        "notice": app.ui.show_tuner.then(|| fallback_notice(app)).flatten(),
    }))
}

fn body(app: &mut SoundApp, ui: &mut Ui) {
    let a4 = reference(app);
    let reading = app.tuner.reading(a4);
    let (r, said) = ui.allocate_exact_size(vec2(ui.available_width().max(280.0), 190.0), Sense::hover());
    let line = match reading {
        Some(n) => {
            // The whole number is made here: a rounded -0 would show its sign.
            let cents = format!("{:+}", n.cents.round() as i32);
            crate::localized_format!("{verdict} · {cents} cents · {hz:.1} Hz", verdict = n.verdict(), cents = cents, hz = n.hz)
        }
        None => match hearing(app) {
            Hearing::Listening => text("Play one note"),
            Hearing::Waiting => text("Waiting for the audio device"),
            Hearing::NoInput => text("No audio input"),
        }
        .to_owned(),
    };
    let figures = dial(ui, r, reading, &line);
    if reading.is_some() {
        // The cents and the frequency, to be read when wanted: they change too often to be announced.
        let figures = ui.interact(figures, ui.scope_id().with("figures"), Sense::hover());
        figures.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &line));
    }
    // Screen readers hear the note and which way to turn, not every cent on the way.
    let name = reading.map_or(line, |n| format!("{} · {}", n.name(), n.verdict()));
    said.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
    ui.ctx().accesskit_node_builder(said.id, |node| {
        node.set_value(name.as_str());
        node.set_live(egui::accesskit::Live::Polite);
    });

    ui.horizontal(|ui| {
        let channels = app.recorder.as_ref().map_or(0, |r| r.channels).max(1);
        let shown = app.ui.tuner_input.min(channels - 1);
        let label = ui.label(text("Input"));
        egui::ComboBox::from_id_salt("tuner-input")
            .width(70.0)
            .selected_text(crate::localized_format!("In {}", shown + 1))
            .show_ui(ui, |ui| {
                for c in 0..channels {
                    if ui.selectable_label(c == shown, crate::localized_format!("In {}", c + 1)).clicked() {
                        app.ui.tuner_input = c;
                    }
                }
            })
            .response
            .labelled_by(label.id);
        ui.add_space(12.0);
        let label = ui.label(text("Reference A"));
        let mut value = a4;
        if ui.add(egui::DragValue::new(&mut value).range(REFERENCE).speed(0.1).max_decimals(1).suffix(" Hz")).labelled_by(label.id).changed() {
            app.ui.tuner_a4 = value;
        }
    });
    if let Some(notice) = fallback_notice(app) {
        let said = ui.add(egui::Label::new(&notice).wrap());
        ui.ctx().accesskit_node_builder(said.id, |node| node.set_live(egui::accesskit::Live::Polite));
    }
}

/// How strongly the circles behind a note that is in tune are drawn, the wider one first.
const GLOW: [f32; 2] = [0.08, 0.12];

/// The colour of a note that is in tune: green, as far as it reads on the dial and its glow.
fn in_tune_ink(t: &Tokens) -> egui::Color32 {
    let glow = GLOW.iter().fold(t.big_counter_bg, |bg, k| bg.lerp_to_gamma(t.meter_green, *k));
    (0..=20u8)
        .map(|i| t.meter_green.lerp_to_gamma(t.text, f32::from(i) / 20.0))
        .find(|c| [t.big_counter_bg, glow].iter().all(|bg| contrast_ratio(*c, *bg) >= 4.5))
        .unwrap_or(t.text)
}

/// From 50 cents flat to 50 sharp around an arc, with the note under its middle. Where `line` was drawn.
fn dial(ui: &Ui, r: Rect, reading: Option<Reading>, line: &str) -> Rect {
    /// How far the arc goes to each side of straight up.
    const SWEEP: f32 = 1.05;
    /// Segments to each side of the middle one.
    const SIDE: i32 = 20;
    let t = Tokens::current();
    let p = ui.painter();
    p.rect_filled(r, 6.0, t.big_counter_bg);
    let radius = (r.width() * 0.52).min(r.height() * 0.86);
    let pivot = pos2(r.center().x, r.min.y + 16.0 + radius);
    let at = |cents: f64, radius: f32| {
        let angle = SWEEP * (cents / 50.0) as f32;
        pivot + vec2(angle.sin(), -angle.cos()) * radius
    };
    let color = |cents: f64| match cents.abs() {
        c if c <= IN_TUNE => t.meter_green,
        c if c <= 25.0 => t.meter_yellow,
        _ => t.meter_red,
    };
    // The needle glides, and comes in from the middle when a note begins.
    let needle = f64::from(ui.ctx().animate_value_with_time(ui.scope_id().with("needle"), reading.map_or(0.0, |n| n.cents as f32), 0.12));
    let on = ui.ctx().animate_bool_with_time(ui.scope_id().with("lit"), reading.is_some(), 0.25);
    for k in -SIDE..=SIDE {
        let cents = f64::from(k) * 50.0 / f64::from(SIDE);
        // Lit from the middle out to the needle.
        let lit = k == 0 || (cents.signum() == needle.signum() && cents.abs() <= needle.abs());
        let strength = if lit { 0.16 + 0.84 * on } else { 0.16 };
        let long = if k % 10 == 0 { 18.0 } else { 12.0 };
        p.line_segment([at(cents, radius - long), at(cents, radius)], Stroke::new(4.0, color(cents).gamma_multiply(strength)));
    }
    for (cents, sign) in [(-50.0, "-50"), (50.0, "+50")] {
        p.text(at(cents, radius - 32.0), Align2::CENTER_CENTER, sign, bold(11.0), t.text_dim);
    }
    if on > 0.0 {
        let (from, to) = (at(needle, radius * 0.62), at(needle, radius + 5.0));
        // A soft glow around the needle.
        for (width, strength) in [(11.0, 0.12), (6.0, 0.25), (2.5, 1.0)] {
            p.line_segment([from, to], Stroke::new(width, color(needle).gamma_multiply(strength * on)));
        }
    }
    let note = pos2(r.center().x, r.max.y - 64.0);
    if let Some(n) = reading {
        let shown = color(n.cents);
        if n.cents.abs() <= IN_TUNE {
            for (size, strength) in [46.0, 38.0].into_iter().zip(GLOW) {
                p.circle_filled(note, size, shown.gamma_multiply(strength));
            }
        }
        p.text(note, Align2::CENTER_CENTER, n.name(), bold(52.0), if n.cents.abs() <= IN_TUNE { in_tune_ink(&t) } else { t.text });
    }
    p.text(pos2(r.center().x, r.max.y - 16.0), Align2::CENTER_CENTER, line, bold(12.0), t.text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use soundcraft_playback::record::Recorder;

    const RATE: u32 = 48_000;

    /// `seconds` of a two-channel input: silence on the first, a string at `hz` on the second.
    fn play(hz: f64, seconds: f64) -> Vec<f32> {
        (0..(seconds * f64::from(RATE)) as usize)
            .flat_map(|i| {
                let at = std::f64::consts::TAU * hz * i as f64 / f64::from(RATE);
                [0.0, (0.1 * at.sin() + 0.15 * (2.0 * at).sin()) as f32]
            })
            .collect()
    }

    fn window() -> Harness<'static, SoundApp> {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.recorder = Some(Recorder::detached("Guitar", RATE, 2));
        app.ui.tuner_input = 1;
        app.run("window.tuner", serde_json::json!({})).unwrap();
        let mut h = Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                crate::fonts::install(ctx, false);
            })
            .with_size(vec2(500.0, 400.0))
            .with_step_dt(0.1)
            .build_ui_state(|ui, app: &mut SoundApp| show(app, ui.ctx()), app);
        h.run_steps(2);
        h
    }

    /// Six callbacks' worth, a frame after each.
    fn hear(h: &mut Harness<'_, SoundApp>, hz: f64) {
        for part in play(hz, 0.6).chunks(2 * RATE as usize / 10) {
            h.state().recorder.as_ref().unwrap().feed(part);
            h.step();
        }
    }

    #[test]
    fn names_the_note_an_input_plays_and_which_way_it_is_off() {
        let mut h = window();
        assert!(h.query_by_label("Play one note").is_some());
        // A guitar's low E, 20 cents flat, sharp and right.
        for (cents, says) in [(-20.0, "E · Flat"), (20.0, "E · Sharp"), (1.0, "E · In tune")] {
            hear(&mut h, 82.4069 * 2f64.powf(cents / 1200.0));
            assert!(h.query_by_label(says).is_some(), "{cents}: {:?}", h.state().tuner.reading(440.0));
        }
        let heard = h.state().tuner.reading(440.0).unwrap();
        assert!((heard.cents - 1.0).abs() < 1.0, "{heard:?}");
        let told = h.state_mut().run("ui.tuner", serde_json::json!({})).unwrap();
        assert_eq!((&told["name"], &told["note"]), (&"E".into(), &40.into()), "{told}");
        assert!((told["cents"].as_f64().unwrap() - 1.0).abs() < 1.0, "{told}");
        // Against another reference the same string is off.
        h.state_mut().ui.tuner_a4 = 446.0;
        h.step();
        assert!(h.query_by_label("E · Flat").is_some());
        // The input's silent channel has no note, and the note goes when the input stops sending.
        h.state_mut().ui.tuner_a4 = 440.0;
        h.run_steps(15);
        assert!(h.query_by_label("Play one note").is_some());
        assert!(h.state_mut().run("ui.tuner", serde_json::json!({})).unwrap()["note"].is_null());
        assert!(h.state().tuner.sound.is_empty(), "what comes next isn't heard together with that");
        h.state_mut().ui.tuner_input = 0;
        hear(&mut h, 110.0);
        assert!(h.query_by_label("Play one note").is_some());
    }

    #[test]
    fn a_new_input_starts_afresh_and_a_lost_one_leaves_no_note() {
        let mut h = window();
        hear(&mut h, 110.0);
        assert!(h.query_by_label("A · In tune").is_some());
        // The cents and the frequency can be read too.
        assert!(h.query_by_label_contains("110.0 Hz").is_some());
        h.state_mut().recorder = Some(Recorder::detached("Other", 2 * RATE, 2));
        h.step();
        assert!(h.query_by_label("Play one note").is_some(), "nothing of the old input is left");
        h.state_mut().recorder = Some(Recorder::detached("Guitar", RATE, 2));
        hear(&mut h, 110.0);
        assert!(h.query_by_label("A · In tune").is_some());
        (h.state_mut().recorder, h.state_mut().recorder_failed) = (None, true);
        h.step();
        assert!(h.query_by_label("No audio input").is_some());
    }

    /// The backend moves the running input to another device: the same channel, but not the same sound.
    #[test]
    fn an_input_moved_to_another_device_leaves_nothing_of_the_old_one() {
        let mut h = window();
        hear(&mut h, 110.0);
        assert!(h.query_by_label("A · In tune").is_some());
        // Sound of the old device still queued when the move is reported.
        h.state().recorder.as_ref().unwrap().feed(&play(110.0, 0.05));
        h.state().recorder.as_ref().unwrap().reroute_for_test();
        h.step();
        assert!(h.query_by_label("Play one note").is_some(), "the old reading is gone");
        assert!(h.state().tuner.sound.is_empty());
        // The new device is heard on its own.
        hear(&mut h, 82.4069);
        assert!(h.query_by_label("E · In tune").is_some(), "{:?}", h.state().tuner.reading(440.0));
        // A move seen once is not dropped again.
        h.step();
        assert!(h.query_by_label("E · In tune").is_some());
    }

    /// The input opened again (a reconnected device) while the window is rolled up is the tuner's too.
    #[test]
    fn closes_the_input_that_opened_while_it_was_collapsed() {
        let mut h = window();
        let id = egui::Id::unique("Tuner").with("collapsing");
        let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(&h.ctx, id, true);
        state.set_open(false);
        state.store(&h.ctx);
        h.run_steps(10);
        assert!(h.query_by_label("Play one note").is_none(), "collapsed");
        h.state_mut().recorder = Some(Recorder::detached("Guitar", RATE, 2));
        h.run_steps(2);
        h.state_mut().run("window.tuner", serde_json::json!({})).unwrap();
        h.step();
        assert!(h.state().recorder.is_none());
    }

    /// The plan of a recording with no audio track armed.
    fn midi_take() -> soundcraft_engine::io::Recording {
        serde_json::from_value(serde_json::json!({"start": 0, "pass": null, "punch": null, "rate": RATE, "takes": []})).unwrap()
    }

    /// Closed before it has listened to the input it opened, or during a take of MIDI only, it leaves no input open.
    #[test]
    fn closes_the_input_it_never_heard_and_one_a_midi_take_does_not_use() {
        let mut h = window();
        h.state_mut().recorder = Some(Recorder::detached("Guitar", RATE, 2));
        h.state_mut().tuner_opened_input = true;
        h.state_mut().run("window.hide_floating", serde_json::json!({})).unwrap();
        h.step();
        assert!(h.state().recorder.is_none(), "never listened to");

        for (midi_only, kept) in [(true, false), (false, true)] {
            let mut h = window();
            h.state_mut().engine.transport.recording = true;
            h.state_mut().take_plan = midi_only.then(midi_take);
            h.state_mut().run("window.tuner", serde_json::json!({})).unwrap();
            h.step();
            assert_eq!(h.state().recorder.is_some(), kept, "MIDI only: {midi_only}");
        }
    }

    /// Arms a new audio track, which then asks for the input.
    fn arm(app: &mut SoundApp) -> u64 {
        app.run("track.new", serde_json::json!({"kind": "audio"})).unwrap();
        let track = app.engine.session().tracks[0].id.0;
        app.run("mix.record_arm", serde_json::json!({"track": track, "value": true})).unwrap();
        track
    }

    /// Without a player nothing is opened here, so what is left shows what the track would open anew.
    #[test]
    fn a_track_does_not_inherit_what_only_the_tuner_met() {
        for fell_back in [false, true] {
            let mut h = window();
            let app = h.state_mut();
            app.recorder.as_mut().unwrap().fell_back = fell_back;
            app.tuner_only_input = true;
            arm(app);
            app.ensure_input();
            assert_eq!(app.recorder.is_none(), fell_back, "only a fallback is opened anew");
        }
        let mut h = window();
        let app = h.state_mut();
        (app.recorder, app.recorder_failed, app.tuner_only_input) = (None, true, true);
        arm(app);
        app.ensure_input();
        assert!(!app.recorder_failed, "the track tries for itself");
        // Nor does one that asks after the tuner has closed.
        (app.recorder_failed, app.tuner_only_input) = (true, true);
        app.release_tuner_input();
        assert!(!app.recorder_failed);
        // What a track met itself stays.
        app.recorder_failed = true;
        app.ensure_input();
        app.release_tuner_input();
        assert!(app.recorder_failed);
    }

    #[test]
    fn an_input_it_opened_closes_once_the_track_is_done_with_it() {
        let mut h = window();
        h.state_mut().tuner_opened_input = true;
        let track = arm(h.state_mut());
        h.state_mut().run("window.tuner", serde_json::json!({})).unwrap();
        h.step();
        assert!(h.state().recorder.is_some(), "the track uses it");
        h.state_mut().run("mix.record_arm", serde_json::json!({"track": track, "value": false})).unwrap();
        h.step();
        assert!(h.state().recorder.is_none());
    }

    #[test]
    fn says_when_it_listens_to_a_fallback_input() {
        let mut h = window();
        let told = h.state_mut().run("ui.tuner", serde_json::json!({})).unwrap();
        assert!(told["notice"].is_null(), "{told}");
        h.state_mut().recorder.as_mut().unwrap().fell_back = true;
        h.state_mut().ui.audio.input = Some("Interface".into());
        h.step();
        assert!(h.query_by_label_contains("“Interface” is not connected").is_some());
        let told = h.state_mut().run("ui.tuner", serde_json::json!({})).unwrap();
        assert!(told["notice"].as_str().is_some_and(|said| said.contains("Guitar")), "{told}");
    }

    #[test]
    fn a_recalled_window_configuration_leaves_the_tuner_as_it_is() {
        let mut h = window();
        h.state_mut().ui.tuner_a4 = 442.0;
        let saved = serde_json::to_value(crate::UiState::default()).unwrap();
        crate::panels::windows::recall_configuration(h.state_mut(), &saved).unwrap();
        let ui = &h.state().ui;
        assert_eq!((ui.show_tuner, ui.tuner_input, ui.tuner_a4), (true, 1, 442.0));
    }

    #[test]
    fn a_note_in_tune_reads_in_both_themes() {
        for light in [false, true] {
            let h = window();
            crate::theme::apply(&h.ctx, light);
            let t = Tokens::current();
            assert!(contrast_ratio(in_tune_ink(&t), t.big_counter_bg) >= 4.5, "light {light}: {:?}", in_tune_ink(&t));
        }
    }

    #[test]
    fn says_so_when_there_is_no_audio_to_listen_to() {
        let mut h = window();
        h.state_mut().recorder = None;
        h.step();
        assert!(h.query_by_label("No audio input").is_some());
        assert!(h.query_by_label("Play one note").is_none());
        let status = |h: &mut Harness<'_, SoundApp>| h.state_mut().run("ui.tuner", serde_json::json!({})).unwrap()["status"].clone();
        assert_eq!(status(&mut h), "no input");
        // An output device that has not answered yet: the input opens after it.
        let (_answer, answered) = std::sync::mpsc::channel();
        let session = h.state().engine.session_arc();
        h.state_mut().player = Some(soundcraft_playback::Player::waiting_for_output(session, answered));
        h.step();
        assert!(h.query_by_label("Waiting for the audio device").is_some());
        assert_eq!(status(&mut h), "waiting");
    }

    #[test]
    fn the_command_chooses_the_input_and_the_reference() {
        let mut h = window();
        hear(&mut h, 110.0);
        let mut run = |p: serde_json::Value| h.state_mut().run("ui.tuner", p);
        let told = run(serde_json::json!({"reference": 446})).unwrap();
        assert_eq!((&told["status"], &told["input"], &told["reference"]), (&"heard".into(), &2.into(), &446.0.into()), "{told}");
        assert!(told["cents"].as_f64().unwrap() < -20.0, "{told}");
        for bad in [
            serde_json::json!({"input": 0}),
            serde_json::json!({"input": 3}),
            serde_json::json!({"input": "2"}),
            serde_json::json!({"input": 1, "reference": 500}),
        ] {
            assert!(run(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(run(serde_json::json!({})).unwrap()["input"], 2, "what is refused changes nothing");
        h.state_mut().window_hidden = true;
        let told = h.state_mut().run("ui.tuner", serde_json::json!({})).unwrap();
        assert_eq!((&told["status"], &told["note"]), (&"hidden".into(), &serde_json::Value::Null), "{told}");
        h.state_mut().window_hidden = false;
        let mut run = |p: serde_json::Value| h.state_mut().run("ui.tuner", p);
        let told = run(serde_json::json!({"input": 1})).unwrap();
        assert_eq!((&told["status"], &told["input"], &told["note"]), (&"listening".into(), &1.into(), &serde_json::Value::Null), "{told}");
    }

    #[test]
    fn listens_only_while_it_is_open() {
        let mut h = window();
        hear(&mut h, 110.0);
        assert!(h.query_by_label("A · In tune").is_some());
        // Another setting leaves it open.
        h.state_mut().run("ui.set", serde_json::json!({"show_transport": true})).unwrap();
        assert!(h.state().ui.show_tuner);
        let toggle = |h: &mut Harness<'_, SoundApp>| {
            h.state_mut().run("window.tuner", serde_json::json!({})).unwrap();
            h.step();
        };
        // A track that listens to the input keeps it, but nothing is kept for the tuner.
        h.state_mut().run("track.new", serde_json::json!({"kind": "audio"})).unwrap();
        let track = h.state().engine.session().tracks[0].id.0;
        h.state_mut().run("mix.record_arm", serde_json::json!({"track": track, "value": true})).unwrap();
        toggle(&mut h);
        let app = h.state();
        assert!(!app.ui.show_tuner);
        app.recorder.as_ref().unwrap().feed(&play(110.0, 0.1));
        assert!(app.recorder.as_ref().unwrap().take_tuned().is_empty());
        assert!(app.tuner.reading(440.0).is_none());
        // Nothing else listens: the input closes with the tuner.
        toggle(&mut h);
        h.state_mut().run("mix.record_arm", serde_json::json!({"track": track, "value": false})).unwrap();
        toggle(&mut h);
        let app = h.state();
        assert!(app.recorder.is_none());
        assert!(!serde_json::to_string(&app.ui).unwrap().contains("show_tuner"), "a restart would open the input unasked");
    }

    #[test]
    fn picture() {
        // For a person to look at, only when asked for.
        let Ok(dir) = std::env::var("SHOT") else { return };
        for light in [false, true] {
            for (name, cents) in [("flat", -28.0), ("tuned", 0.5)] {
                let mut h = window();
                crate::theme::apply(&h.ctx, light);
                hear(&mut h, 82.4069 * 2f64.powf(cents / 1200.0));
                h.render().unwrap().save(format!("{dir}/tuner-{name}-{light}.png")).unwrap();
                h.state_mut().recorder.as_mut().unwrap().fell_back = true;
                h.run_steps(2);
                h.render().unwrap().save(format!("{dir}/tuner-fallback-{name}-{light}.png")).unwrap();
            }
        }
    }
}
