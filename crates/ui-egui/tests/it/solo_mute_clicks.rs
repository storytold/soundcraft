//! Modifier clicks on the track headers' Solo, Mute, Record Enable and TrackInput buttons.

use egui::{Event, Modifiers, PointerButton, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::TrackKind;
use soundcraft_ui_egui::{Services, SoundApp};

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
    harness_in(xor, false)
}

fn harness_in(xor: bool, mix: bool) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    if mix {
        app.run("window.mix", json!({})).unwrap();
    }
    app.run("track.height", json!({"tracks": ["Kick", "Snare", "Bass"], "height": "medium"})).unwrap();
    app.run("options.solo_mode", json!({"mode": "sip", "xor": xor})).unwrap();
    harness_with(app)
}

fn harness_with(app: SoundApp) -> Harness<'static, SoundApp> {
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
fn alt_click_on_mute_sets_every_track_to_match() {
    let mut h = harness(false);
    click(&mut h, "Mute for Snare", ALT);
    assert_eq!(muted(&h), every_track(&h));
    click(&mut h, "Mute for Kick", Modifiers::NONE);
    assert!(!muted(&h).contains(&"Kick".to_string()));
    click(&mut h, "Mute for Snare", ALT);
    assert!(muted(&h).is_empty(), "{:?}", muted(&h));
}

const ALT_SHIFT: Modifiers = Modifiers { alt: true, shift: true, ..Modifiers::NONE };

#[test]
fn alt_and_alt_shift_clicks_on_record_and_input_set_all_or_selected_tracks() {
    for mix in [false, true] {
        for (button, pick) in [
            ("Record enable", (|t: &soundcraft_model::Track| t.mixer.record_arm) as fn(&soundcraft_model::Track) -> bool),
            ("Input monitoring", |t: &soundcraft_model::Track| t.mixer.input_monitor),
        ] {
            let mut h = harness_in(false, mix);
            let at = |track: &str| format!("{button} for {track}");
            let records = on(&h, |t| t.kind.has_playlist());
            assert!(records.len() > 3, "the demo has more recording tracks than the three clicked here");
            click(&mut h, &at("Snare"), ALT);
            assert_eq!(on(&h, pick), records, "{button}, mix {mix}: Alt-click sets every recording track");
            click(&mut h, &at("Kick"), ALT);
            assert!(on(&h, pick).is_empty(), "{button}, mix {mix}: Alt-click on a lit button clears them all");

            h.state_mut().run("edit.select", json!({"tracks": ["Kick", "Snare"]})).unwrap();
            click(&mut h, &at("Kick"), ALT_SHIFT);
            assert_eq!(on(&h, pick), ["Kick", "Snare"], "{button}, mix {mix}: Alt-Shift-click sets the selected tracks");
            click(&mut h, &at("Bass"), ALT_SHIFT);
            assert_eq!(on(&h, pick), ["Kick", "Snare", "Bass"], "{button}, mix {mix}: on an unselected track it is a plain click");
            click(&mut h, &at("Bass"), Modifiers::NONE);
            assert_eq!(on(&h, pick), ["Kick", "Snare"], "{button}, mix {mix}: a plain click toggles its own track");
        }
    }
}

#[test]
fn alt_shift_click_keeps_to_the_selected_tracks_of_a_mix_group() {
    for button in ["Record enable", "Input monitoring"] {
        let mut h = harness(false);
        h.state_mut()
            .run("track.group", json!({"tracks": ["Kick", "Snare", "Bass"], "edit": false, "attributes": ["record", "input_monitor"]}))
            .unwrap();
        h.state_mut().run("edit.select", json!({"tracks": ["Kick", "Snare"]})).unwrap();
        click(&mut h, &format!("{button} for Kick"), ALT_SHIFT);
        let pick: fn(&soundcraft_model::Track) -> bool = if button == "Record enable" { |t| t.mixer.record_arm } else { |t| t.mixer.input_monitor };
        assert_eq!(on(&h, pick), ["Kick", "Snare"], "{button}: Bass, grouped but not selected, stays off");
    }
}

#[test]
fn alt_and_alt_shift_clicks_leave_video_tracks_alone() {
    for (button, pick) in [
        ("Record enable", (|t: &soundcraft_model::Track| t.mixer.record_arm) as fn(&soundcraft_model::Track) -> bool),
        ("Input monitoring", |t: &soundcraft_model::Track| t.mixer.input_monitor),
    ] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        for (kind, name) in [("video", "Movie"), ("midi", "Keys"), ("instrument", "Synth")] {
            app.run("track.new", json!({"kind": kind, "name": name})).unwrap();
        }
        app.run("edit.select", json!({"tracks": ["Movie", "Keys", "Synth"]})).unwrap();
        let mut h = harness_with(app);
        let at = |track: &str| format!("{button} for {track}");
        for modifiers in [ALT, ALT_SHIFT] {
            click(&mut h, &at("Keys"), modifiers);
            assert_eq!(on(&h, pick), ["Keys", "Synth"], "{button}: the Video track stays off");
            click(&mut h, &at("Movie"), modifiers);
            assert_eq!(on(&h, pick), ["Movie", "Keys", "Synth"], "{button}: its own button is a plain click");
            click(&mut h, &at("Movie"), modifiers);
            click(&mut h, &at("Keys"), modifiers);
            assert!(on(&h, pick).is_empty(), "{button}: and both turn off again");
        }

        click(&mut h, &at("Movie"), Modifiers::NONE);
        click(&mut h, &at("Keys"), Modifiers::NONE);
        assert_eq!(on(&h, pick), ["Movie", "Keys"], "{button}: a Video track armed by hand");
        click(&mut h, &at("Keys"), ALT);
        assert!(on(&h, pick).is_empty(), "{button}: Alt-click on a lit button clears the Video track too: {:?}", on(&h, pick));
        click(&mut h, &at("Movie"), Modifiers::NONE);
        click(&mut h, &at("Keys"), Modifiers::NONE);
        click(&mut h, &at("Keys"), ALT_SHIFT);
        assert!(on(&h, pick).is_empty(), "{button}: Alt-Shift-click on a lit selected track clears the selected ones, Video included");
    }
}

const CMD_ALT: Modifiers = Modifiers { alt: true, ..CMD };
const CMD_ALT_SHIFT: Modifiers = Modifiers { shift: true, ..CMD_ALT };

/// Names of the tracks in Record Safe.
fn record_safe(h: &Harness<'_, SoundApp>) -> Vec<String> {
    let s = h.state().engine.session();
    s.tracks.iter().filter(|t| soundcraft_engine::record_safe::is_on(s, t.id)).map(|t| t.name.clone()).collect()
}

#[test]
fn command_click_on_record_toggles_record_safe_and_a_plain_click_then_says_why_nothing_arms() {
    for mix in [false, true] {
        let mut h = harness_in(false, mix);
        let armed = |h: &Harness<'_, SoundApp>| on(h, |t| t.mixer.record_arm);
        let says =
            |h: &Harness<'_, SoundApp>, label: &str| h.get_by_label(label).accesskit_node().description().is_some_and(|d| d.contains("Record Safe"));
        click(&mut h, "Record enable for Kick", Modifiers::NONE);
        click(&mut h, "Record enable for Kick", CMD);
        assert_eq!(record_safe(&h), ["Kick"], "mix {mix}");
        assert!(armed(&h).is_empty(), "mix {mix}: the armed track leaves record");
        assert!(says(&h, "Record enable for Kick") && !says(&h, "Record enable for Snare"), "mix {mix}");

        click(&mut h, "Record enable for Kick", Modifiers::NONE);
        assert!(armed(&h).is_empty(), "mix {mix}");
        let refusal = h.state().ui.status.clone();
        assert!(refusal.contains("Record Safe") && refusal.contains("-click"), "mix {mix}: {refusal}");
        h.state_mut().ui.status.clear();
        let kick = h.state().engine.session().tracks.iter().find(|t| t.name == "Kick").unwrap().id.0;
        h.state_mut().run("edit.select", json!({"tracks": [kick]})).unwrap();
        h.key_press_modifiers(Modifiers::SHIFT, egui::Key::R);
        h.run_steps(2);
        assert_eq!(h.state().ui.status, refusal, "mix {mix}: Shift+R gives the same hint as the click");
        click(&mut h, "Record enable for Snare", ALT);
        assert!(armed(&h).contains(&"Snare".into()) && !armed(&h).contains(&"Kick".into()), "mix {mix}: {:?}", armed(&h));
        assert!(h.state().ui.status.contains("Record Safe"), "mix {mix}: {}", h.state().ui.status);

        click(&mut h, "Record enable for Kick", Modifiers::NONE);
        assert_eq!(h.state().ui.status, refusal, "mix {mix}");
        click(&mut h, "Record enable for Kick", CMD);
        assert_ne!(h.state().ui.status, refusal, "mix {mix}: the hint goes once it is no longer true");
        assert!(record_safe(&h).is_empty() && !says(&h, "Record enable for Kick"), "mix {mix}");

        click(&mut h, "Record enable for Kick", CMD);
        click(&mut h, "Record enable for Kick", Modifiers::NONE);
        assert_eq!(h.state().ui.status, refusal, "mix {mix}");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        click(&mut h, "Record enable for Kick", Modifiers::NONE);
        assert!(armed(&h).contains(&"Kick".into()), "mix {mix}");
        assert_ne!(h.state().ui.status, refusal, "mix {mix}: nor does it stay when Undo released the track");
    }
}

#[test]
fn command_alt_clicks_on_record_protect_all_or_the_selected_tracks() {
    let mut h = harness(false);
    let records = on(&h, |t| t.kind.has_playlist());
    click(&mut h, "Record enable for Snare", CMD_ALT);
    assert_eq!(record_safe(&h), records);
    click(&mut h, "Record enable for Kick", CMD_ALT);
    assert!(record_safe(&h).is_empty(), "on a protected track it releases them all");
    h.state_mut().run("edit.select", json!({"tracks": ["Kick", "Snare"]})).unwrap();
    click(&mut h, "Record enable for Kick", CMD_ALT_SHIFT);
    assert_eq!(record_safe(&h), ["Kick", "Snare"]);
}

/// Options › Solo Mode › Momentary: a track is soloed while its button is held, wherever the pointer goes meanwhile.
#[test]
fn momentary_solos_last_while_the_button_is_held() {
    for mix in [false, true] {
        let mut h = harness_in(false, mix);
        h.state_mut().run("options.solo_mode", json!({"mode": "afl", "momentary": true})).unwrap();
        for _ in 0..3 {
            step(&mut h);
        }
        let pos = h.get_by_label("Solo for Kick").rect().center();
        let press = |pressed, pos| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.state_mut().synthetic.extend([Event::PointerMoved(pos), press(true, pos)]);
        for _ in 0..4 {
            step(&mut h);
        }
        assert_eq!(soloed(&h), ["Kick"], "mix {mix}: held");
        let away = pos + vec2(200.0, 60.0);
        h.state_mut().synthetic.push(Event::PointerMoved(away));
        for _ in 0..4 {
            step(&mut h);
        }
        assert_eq!(soloed(&h), ["Kick"], "mix {mix}: still held");
        h.state_mut().synthetic.push(press(false, away));
        for _ in 0..4 {
            step(&mut h);
        }
        assert!(soloed(&h).is_empty(), "mix {mix}: let go");
        // A click with a modifier acts as in the other modes.
        click(&mut h, "Solo for Kick", ALT);
        assert!(soloed(&h).len() > 1, "mix {mix}: Alt solos all tracks");
    }
}
