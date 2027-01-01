//! Escape closes the topmost floating tool window, one per press, and leaves the others open. A menu, a text field
//! or Search on top takes the Escape instead.

use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

type AppHarness = Harness<'static, SoundApp>;

fn harness() -> AppHarness {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h
}

fn escape(h: &mut AppHarness) {
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
}

/// Whether the window named `title` is on screen, as the accessibility tree reports it.
fn shown(h: &AppHarness, title: &str) -> bool {
    h.query_by_role_and_label(Role::Window, title).is_some()
}

/// Brings a window to the top by a click on its title bar.
fn raise(h: &mut AppHarness, title: &str) {
    let rect = h.get_by_role_and_label(Role::Window, title).rect();
    let pos = egui::pos2(rect.center().x, rect.top() + 8.0);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(3);
}

fn open_two(h: &mut AppHarness) {
    h.state_mut().ui.show_transport = true;
    h.state_mut().ui.show_big_counter = true;
    h.run_steps(3);
    assert!(shown(h, "Transport") && shown(h, "Big Counter"), "both windows are up");
}

#[test]
fn escape_closes_only_the_window_on_top_one_per_press() {
    let mut h = harness();
    open_two(&mut h);
    // Each window is raised in turn, so the one that closes is the one on top, not the one drawn first or last.
    for (top, under) in [("Transport", "Big Counter"), ("Big Counter", "Transport")] {
        raise(&mut h, top);
        escape(&mut h);
        assert!(!shown(&h, top), "Escape closes {top}, the window on top");
        assert!(shown(&h, under), "{under}, under it, stays open");
        escape(&mut h);
        assert!(!shown(&h, under), "the next Escape closes {under}");
        open_two(&mut h);
    }
}

#[test]
fn search_takes_the_escape_before_the_windows() {
    let mut h = harness();
    open_two(&mut h);
    h.state_mut().ui.show_search = true;
    h.run_steps(3);
    escape(&mut h);
    assert!(!h.state().ui.show_search, "Escape closes Search");
    assert!(shown(&h, "Transport") && shown(&h, "Big Counter"), "and no window under it");
}

#[test]
fn the_crash_notice_takes_the_escape_before_the_windows() {
    use soundcraft_dsp::plugin_activity::{Action, Note};
    for named in [true, false] {
        let mut h = harness();
        open_two(&mut h);
        if named {
            h.state_mut().plugin_crash_notices = vec![Note { plugin: "Bad Reverb".into(), format: "VST3".into(), action: Action::SetUp }];
        } else {
            h.state_mut().playback_crash = Some("Night Drive".into());
        }
        h.run_steps(3);
        escape(&mut h);
        assert!(h.state().plugin_crash_notices.is_empty() && h.state().playback_crash.is_none(), "Escape closes the notice");
        assert!(shown(&h, "Transport") && shown(&h, "Big Counter"), "and no window under it");
        escape(&mut h);
        assert!(shown(&h, "Transport") != shown(&h, "Big Counter"), "the next Escape closes the window on top");
    }
}

/// A text field that has the keyboard takes the Escape, one in a floating window too. With the focus elsewhere, Escape
/// closes the window.
#[test]
fn a_text_field_takes_the_escape_before_the_windows() {
    let mut h = harness();
    let (track, slot) = {
        let s = h.state().engine.session();
        let t = s.tracks.iter().find(|t| t.mixer.inserts.iter().flatten().any(|i| i.plugin == "compressor")).unwrap();
        (t.id, t.mixer.inserts.iter().position(|i| i.as_ref().is_some_and(|i| i.plugin == "compressor")).unwrap())
    };
    h.state_mut().ui.plugin_windows.push((track, slot));
    h.run_steps(3);
    let windows = |h: &AppHarness| h.state().ui.plugin_windows.len();
    assert_eq!(windows(&h), 1);
    let field = h
        .get_all_by_role(Role::SpinButton)
        .chain(h.get_all_by_role(Role::TextInput))
        .find(|n| n.accesskit_node().label().is_some_and(|l| l.contains("Threshold")));
    field.expect("the plugin's Threshold has a value field").focus();
    h.run_steps(3);
    escape(&mut h);
    assert_eq!(windows(&h), 1, "the field takes the Escape");
    h.ctx.memory_mut(|m| m.stop_text_input());
    h.run_steps(3);
    escape(&mut h);
    assert_eq!(windows(&h), 0, "without it the window closes");
}

/// Escape during a drag ends the drag and leaves the windows open. The next one closes the window on top.
#[test]
fn a_drag_takes_the_escape_before_the_windows() {
    let mut h = harness();
    open_two(&mut h);
    raise(&mut h, "Transport");
    let rect = h.get_by_role_and_label(Role::Window, "Transport").rect();
    let grab = egui::pos2(rect.center().x, rect.top() + 8.0);
    h.event(egui::Event::PointerMoved(grab));
    h.event(egui::Event::PointerButton { pos: grab, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
    h.event(egui::Event::PointerMoved(grab + vec2(60.0, 40.0)));
    h.run_steps(2);
    assert!(h.ctx.dragged_id().is_some(), "the window is being dragged");
    escape(&mut h);
    assert!(shown(&h, "Transport") && shown(&h, "Big Counter"), "the drag takes the Escape");
    let pos = grab + vec2(60.0, 40.0);
    h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
    escape(&mut h);
    assert!(!shown(&h, "Transport"), "with the drag over, Escape closes the window on top");
}

/// Any other tool window over Transport takes the Escape, so Transport, which it may cover, never closes in its place.
#[test]
fn every_tool_window_closes_before_the_one_behind_it() {
    let mut h = harness();
    h.state_mut().ui.show_transport = true;
    h.run_steps(3);
    let mut wrong = Vec::new();
    for (command, title) in [
        ("window.automation", "Automation"),
        ("window.beat_detective", "Beat Analysis"),
        ("window.import_aaf", "Import Session Data — AAF"),
        ("window.loudness", "Loudness"),
        ("window.midi_ops", "MIDI Operations"),
        ("window.midi_track_offsets", "MIDI Track Offsets"),
        ("window.renderer", "Renderer"),
        ("window.rtp", "MIDI Real-Time Properties"),
        ("window.score", "Score Editor"),
        ("window.tempo_ops", "Tempo Operations"),
        ("window.time_ops", "Time Operations"),
        ("window.ui_customization", "Appearance"),
        ("window.video", "Video"),
        ("window.video_universe", "Video Universe"),
        ("window.workspace", "Workspace"),
    ] {
        h.state_mut().run(command, json!({})).unwrap();
        h.run_steps(3);
        raise(&mut h, title);
        assert!(shown(&h, title) && shown(&h, "Transport"), "{title} is up over Transport");
        escape(&mut h);
        if shown(&h, title) || !shown(&h, "Transport") {
            wrong.push(title);
            // A window left open would be in the way of the next one.
            h = harness();
            h.state_mut().ui.show_transport = true;
            h.run_steps(3);
        }
    }
    h.state_mut().ui.audiosuite = Some("normalize".into());
    h.run_steps(3);
    escape(&mut h);
    if h.state().ui.audiosuite.is_some() || !shown(&h, "Transport") {
        wrong.push("AudioSuite");
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// The key's auto-repeats are not presses of their own: Escape held a moment longer closes one window, or only ends the drag.
#[test]
fn a_held_escape_acts_once() {
    let hold = |h: &mut AppHarness| {
        for n in 0..6 {
            h.event(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: n < 5,
                repeat: (1..5).contains(&n),
                modifiers: egui::Modifiers::NONE,
            });
            h.run_steps(1);
        }
    };
    let mut h = harness();
    open_two(&mut h);
    hold(&mut h);
    let left = [shown(&h, "Transport"), shown(&h, "Big Counter")];
    let mut h = harness();
    open_two(&mut h);
    let rect = h.get_by_role_and_label(Role::Window, "Transport").rect();
    let grab = egui::pos2(rect.center().x, rect.top() + 8.0);
    h.event(egui::Event::PointerMoved(grab));
    h.event(egui::Event::PointerButton { pos: grab, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
    h.event(egui::Event::PointerMoved(grab + vec2(60.0, 40.0)));
    h.run_steps(2);
    assert!(h.ctx.dragged_id().is_some(), "the window is being dragged");
    hold(&mut h);
    assert!(h.ctx.dragged_id().is_none(), "the Escape ended the drag");
    let after_drag = [shown(&h, "Transport"), shown(&h, "Big Counter")];
    assert_eq!((left.iter().filter(|w| **w).count(), after_drag), (1, [true, true]), "windows left after a hold, and after a hold that ends a drag");
}

/// On a slow frame the key can come up and go down again before the next pass: that is a second press.
#[test]
fn a_second_escape_in_the_same_pass_as_the_release_counts() {
    let mut h = harness();
    open_two(&mut h);
    let key = |pressed| egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
    h.input_mut().events.push(key(true));
    h.run_steps(1);
    h.input_mut().events.extend([key(false), key(true)]);
    h.run_steps(1);
    h.input_mut().events.push(key(false));
    h.run_steps(2);
    assert_eq!([shown(&h, "Transport"), shown(&h, "Big Counter")], [false, false], "windows left after two presses");
}

/// Clicking a number field in a floating tool window (Tempo Operations start tempo, Beat Analysis Sensitivity)
/// lets the first Escape leave the field (and revert any draft) and the second Escape close the window.
#[test]
fn two_escapes_leave_a_tool_windows_number_field_and_close_the_window() {
    for (command, title, field_label) in
        [("window.tempo_ops", "Tempo Operations", "Start tempo (BPM)"), ("window.beat_detective", "Beat Analysis", "Sensitivity")]
    {
        let mut h = harness();
        h.state_mut().run(command, json!({})).unwrap();
        h.run_steps(3);
        assert!(shown(&h, title), "{title} opened");
        h.get_by_role_and_label(Role::SpinButton, field_label).click();
        h.run_steps(3);
        assert!(h.ctx.text_edit_focused(), "{title}: clicking {field_label} enters text edit");
        escape(&mut h);
        assert!(shown(&h, title), "{title}: first Escape leaves the window open");
        assert!(!h.ctx.text_edit_focused(), "{title}: first Escape leaves {field_label}");
        escape(&mut h);
        assert!(!shown(&h, title), "{title}: second Escape closes the window");
    }

    // With a typed draft in Tempo Operations, first Escape reverts the draft and leaves the field; second closes.
    let mut h = harness();
    h.state_mut().run("window.tempo_ops", json!({})).unwrap();
    h.run_steps(3);
    let before = h.state().ops.tempo_start;
    h.get_by_role_and_label(Role::SpinButton, "Start tempo (BPM)").click();
    h.run_steps(3);
    h.event(egui::Event::Text("222".into()));
    h.run_steps(2);
    escape(&mut h);
    assert!(shown(&h, "Tempo Operations"), "first Escape leaves Tempo Operations open");
    assert!(!h.ctx.text_edit_focused(), "first Escape leaves the number field");
    assert_eq!(h.state().ops.tempo_start, before, "first Escape reverts the typed draft");
    escape(&mut h);
    assert!(!shown(&h, "Tempo Operations"), "second Escape closes Tempo Operations");
}

/// Escape in a Craft text or number field's context menu inside a tool window closes only the menu, leaving the tool
/// window open; once focus leaves the field, Escape closes the window.
#[test]
fn escape_in_a_tool_window_fields_menu_keeps_the_window_open() {
    let mut h = harness();
    h.state_mut().run("window.beat_detective", json!({})).unwrap();
    h.run_steps(4);
    assert!(shown(&h, "Beat Analysis"), "Beat Analysis is open");
    for (role, label) in [(Role::TextInput, "Start"), (Role::SpinButton, "Sensitivity")] {
        // Right-click the Craft field to open its context menu.
        h.get_by_role_and_label(role, label).click_secondary();
        h.run_steps(4);
        assert!(h.query_by_label("Paste").is_some(), "{label}: context menu opened");
        escape(&mut h);
        assert!(h.query_by_label("Paste").is_none(), "{label}: Escape closes the context menu");
        assert!(shown(&h, "Beat Analysis"), "{label}: Beat Analysis stays open after Escape closes its field's menu");
    }
    h.get_by_role_and_label(Role::Button, "Capture Selection").focus();
    h.run_steps(3);
    escape(&mut h);
    assert!(!shown(&h, "Beat Analysis"), "once focus leaves the text field, Escape closes Beat Analysis");
}
