//! Modifier clicks on the track headers' and Mix window strips' Solo and Mute buttons.

use egui::{Event, Modifiers, PointerButton, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::TrackKind;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

const ALT: Modifiers = Modifiers { alt: true, ..Modifiers::NONE };
const SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::NONE };
const CMD: Modifiers = Modifiers { mac_cmd: cfg!(target_os = "macos"), ctrl: !cfg!(target_os = "macos"), command: true, ..Modifiers::NONE };

fn step(h: &mut Harness<'_, SoundApp>) {
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    *h.input_mut() = raw;
    h.step();
}

/// Click the button whose accessible name is `label`, holding `modifiers`.
fn click(h: &mut Harness<'_, SoundApp>, label: &str, modifiers: Modifiers) {
    let pos = h.get_by_label(label).rect().center();
    h.state_mut().synthetic.extend([
        Event::ModifiersChanged(modifiers),
        Event::PointerMoved(pos),
        Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers },
        Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers },
        Event::ModifiersChanged(Modifiers::NONE),
    ]);
    for _ in 0..6 {
        step(h);
    }
}

fn harness(xor: bool) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("track.height", json!({"tracks": ["Kick", "Snare", "Bass"], "height": "medium"})).unwrap();
    app.run("options.solo_mode", json!({"mode": "sip", "xor": xor})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    for _ in 0..6 {
        step(&mut h);
    }
    h
}

/// The Mix window with the demo tracks, whose strips carry their own Solo and Mute buttons.
fn mix_harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    for _ in 0..8 {
        step(&mut h);
    }
    h
}

/// Names of the tracks whose `pick` is on, master left out.
fn on(h: &Harness<'_, SoundApp>, pick: fn(&soundcraft_model::Track) -> bool) -> Vec<String> {
    h.state().engine.session().tracks.iter().filter(|t| t.kind != TrackKind::Master && pick(t)).map(|t| t.name.clone()).collect()
}

fn soloed(h: &Harness<'_, SoundApp>) -> Vec<String> {
    on(h, |t| t.mixer.solo)
}

fn muted(h: &Harness<'_, SoundApp>) -> Vec<String> {
    on(h, |t| t.mixer.mute)
}

fn every_track(h: &Harness<'_, SoundApp>) -> Vec<String> {
    on(h, |_| true)
}

#[test]
fn alt_click_on_a_lit_solo_clears_every_solo() {
    let mut h = harness(false);
    click(&mut h, "Solo for Kick", Modifiers::NONE);
    click(&mut h, "Solo for Snare", Modifiers::NONE);
    assert_eq!(soloed(&h), ["Kick", "Snare"]);
    click(&mut h, "Solo for Kick", ALT);
    assert!(soloed(&h).is_empty(), "{:?}", soloed(&h));
    click(&mut h, "Solo for Bass", ALT);
    assert_eq!(soloed(&h), every_track(&h));
}

#[test]
fn shift_click_adds_a_solo_in_x_or_mode() {
    let mut h = harness(true);
    click(&mut h, "Solo for Kick", Modifiers::NONE);
    click(&mut h, "Solo for Snare", Modifiers::NONE);
    assert_eq!(soloed(&h), ["Snare"], "X-OR mode cancels the previous solo");
    click(&mut h, "Solo for Bass", SHIFT);
    assert_eq!(soloed(&h), ["Snare", "Bass"]);
    click(&mut h, "Solo for Snare", SHIFT);
    assert_eq!(soloed(&h), ["Bass"]);
}

/// Whether the button named `label` says it is Solo Safe to assistive technology.
fn says_solo_safe(h: &Harness<'_, SoundApp>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().description().is_some_and(|d| d.contains("Solo Safe"))
}

#[test]
fn command_click_on_solo_toggles_solo_safe_only() {
    let mut h = harness(false);
    let safe = |h: &Harness<'_, SoundApp>| on(h, |t| t.mixer.solo_safe);
    click(&mut h, "Solo for Kick", CMD);
    assert_eq!(safe(&h), ["Kick"]);
    assert!(soloed(&h).is_empty());
    assert!(says_solo_safe(&h, "Solo for Kick"), "a Solo Safe track's Solo button says so");
    assert!(!says_solo_safe(&h, "Solo for Snare"));
    click(&mut h, "Solo for Kick", CMD);
    assert!(safe(&h).is_empty());
    assert!(!says_solo_safe(&h, "Solo for Kick"), "the mark goes with Solo Safe");
}

#[test]
fn command_click_on_a_mix_strip_solo_toggles_solo_safe_only() {
    let mut h = mix_harness();
    let safe = |h: &Harness<'_, SoundApp>| on(h, |t| t.mixer.solo_safe);
    click(&mut h, "Solo for Kick", CMD);
    assert_eq!(safe(&h), ["Kick"]);
    assert!(soloed(&h).is_empty(), "toggling Solo Safe does not solo the track");
    assert!(says_solo_safe(&h, "Solo for Kick"), "a Solo Safe strip's Solo button says so");
    assert!(!says_solo_safe(&h, "Solo for Snare"));
    click(&mut h, "Solo for Snare", Modifiers::NONE);
    assert_eq!(soloed(&h), ["Snare"], "a plain click on a Mix strip's Solo still solos that track");
    assert_eq!(safe(&h), ["Kick"], "a plain click leaves Solo Safe alone");
    click(&mut h, "Solo for Kick", CMD);
    assert!(safe(&h).is_empty());
    assert!(!says_solo_safe(&h, "Solo for Kick"), "the mark goes with Solo Safe");
    assert_eq!(soloed(&h), ["Snare"], "clearing Solo Safe does not change the solo");
}

#[test]
fn alt_click_on_mute_sets_every_track_to_match() {
    let mut h = harness(false);
    click(&mut h, "Mute for Snare", ALT);
    assert_eq!(muted(&h), every_track(&h));
    click(&mut h, "Mute for Kick", Modifiers::NONE);
    assert!(!muted(&h).contains(&"Kick".to_string()));
    click(&mut h, "Mute for Snare", ALT);
    assert!(muted(&h).is_empty(), "{:?}", muted(&h));
}
