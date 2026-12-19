//! Clip List › Clear, Track › Delete and Clip › Unloop ask on the dialog host: each is a dialog named by its title, its answers are buttons named by their labels, the default answer has the focus as it opens, Tab reaches every
//! answer, and Enter on a focused Cancel or Escape answers nothing.

use egui::accesskit::Role;
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, menus};

type AppHarness = Harness<'static, SoundApp>;

/// A dialog's role: craft-ui's prompt reports the dialog role (an alert dialog would do too).
fn is_dialog(role: Role) -> bool {
    matches!(role, Role::Dialog | Role::AlertDialog)
}

/// A question, how to open it on the demo session, and what it shows.
struct Question {
    /// The dialog's name in `open_name`.
    name: &'static str,
    title: &'static str,
    /// The answers' labels, the default first.
    answers: &'static [&'static str],
    open: fn(&mut SoundApp),
}

const QUESTIONS: [Question; 3] = [
    Question {
        name: "clear_clips",
        title: "Clear",
        answers: &["Remove", "Cancel"],
        open: |app| {
            let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].id;
            assert!(app.dialogs.open_clear(&app.engine, vec![clip], vec![]));
        },
    },
    Question {
        name: "delete_tracks",
        title: "Delete Track",
        answers: &["Delete", "Cancel"],
        open: |app| {
            let kick = app.engine.session().track_by_name("Kick").unwrap().id;
            assert!(app.dialogs.open_delete_tracks(&app.engine, vec![kick]));
        },
    },
    Question {
        name: "unloop",
        title: "Unloop",
        answers: &["Remove", "Flatten", "Cancel"],
        open: |app| {
            let clip = app.engine.session().track_by_name("Snare").unwrap().clips()[0].id;
            app.run("clip.loop", json!({"clip": clip.0, "count": 3})).unwrap();
            app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
            menus::invoke_menu(app, "clip.unloop", "Clip > Unloop...");
        },
    },
];

/// The demo session with `q` asked, drawn for a few passes.
fn asked(q: &Question) -> AppHarness {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    (q.open)(&mut app);
    assert_eq!(app.dialogs.open_name(), Some(q.name));
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

/// The accessibility name of the widget that has the keyboard focus.
fn focused_name(h: &AppHarness) -> Option<String> {
    h.query_by(|n| n.is_focused()).and_then(|n| n.accesskit_node().label())
}

fn press(h: &mut AppHarness, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

/// The session as the answers can change it: each track's name and clips with their loop ids.
fn session(h: &AppHarness) -> Vec<(String, Vec<(u64, Option<u64>)>)> {
    let s = h.state().engine.session();
    s.tracks.iter().map(|t| (t.name.clone(), t.clips().iter().map(|c| (c.id.0, c.loop_id)).collect())).collect()
}

#[test]
fn each_question_is_a_dialog_named_by_its_title_with_its_answers_as_buttons() {
    for q in &QUESTIONS {
        let h = asked(q);
        let dialog = h.query_by(|n| is_dialog(n.role()));
        let dialog = dialog.unwrap_or_else(|| panic!("{}: no dialog", q.name));
        let label = dialog.accesskit_node().label().unwrap_or_default();
        assert!(label.starts_with(q.title), "{}: the dialog is named by its title, not {label:?}", q.name);
        for answer in q.answers {
            let button = h.get_by_role_and_label(Role::Button, answer);
            let named = button.accesskit_node().label().unwrap_or_default();
            assert!(named.starts_with(answer), "{}: {answer}'s name starts with its label, not {named:?}", q.name);
            assert!(!button.accesskit_node().is_disabled(), "{}: {answer} can be pressed", q.name);
        }
        assert_eq!(focused_name(&h).as_deref(), Some(q.answers[0]), "{}: the default answer has the focus as it opens", q.name);
        assert_eq!(h.state().dialogs.open_name(), Some(q.name), "{}: drawing it answers nothing", q.name);
    }
}

#[test]
fn tab_reaches_every_answer_and_comes_back_and_shift_tab_goes_back() {
    for q in &QUESTIONS {
        let mut h = asked(q);
        let start = focused_name(&h);
        // One cycle: the answers and the title bar's Close. The row's order follows the OS (the default answer is first
        // on Windows and last on macOS and Linux), so the cycle is checked as a set, not as a sequence.
        let cycle = q.answers.len() + 1;
        let inside = |f: &str| q.answers.contains(&f) || f == "Close";
        let mut reached = Vec::new();
        for _ in 0..cycle {
            press(&mut h, Modifiers::NONE, Key::Tab);
            let f = focused_name(&h).unwrap_or_default();
            assert!(inside(&f), "{}: Tab stays in the question, not on {f:?}", q.name);
            reached.push(f);
        }
        for answer in q.answers {
            assert!(reached.iter().any(|f| f == answer), "{}: Tab reaches {answer} within one cycle, reached {reached:?}", q.name);
        }
        assert_eq!(focused_name(&h), start, "{}: one cycle of Tab comes back to the default answer", q.name);
        press(&mut h, Modifiers::SHIFT, Key::Tab);
        assert_eq!(focused_name(&h).as_deref(), Some(reached[cycle - 2].as_str()), "{}: Shift+Tab goes back", q.name);
        assert_eq!(h.state().dialogs.open_name(), Some(q.name), "{}: moving the focus answers nothing", q.name);
    }
}

#[test]
fn enter_on_a_focused_cancel_and_escape_answer_nothing() {
    for q in &QUESTIONS {
        for cancel_by_enter in [true, false] {
            let mut h = asked(q);
            let before = session(&h);
            if cancel_by_enter {
                // One cycle through the question: its answers and the title bar's Close.
                for _ in 0..=q.answers.len() {
                    if focused_name(&h).as_deref() == Some("Cancel") {
                        break;
                    }
                    press(&mut h, Modifiers::NONE, Key::Tab);
                }
                assert_eq!(focused_name(&h).as_deref(), Some("Cancel"), "{}: Tab reaches Cancel", q.name);
                press(&mut h, Modifiers::NONE, Key::Enter);
            } else {
                press(&mut h, Modifiers::NONE, Key::Escape);
            }
            assert_eq!(h.state().dialogs.open_name(), None, "{}: the question closes", q.name);
            assert_eq!(session(&h), before, "{}: nothing changes", q.name);
            assert!(h.query_by(|n| is_dialog(n.role())).is_none(), "{}: the prompt is gone", q.name);
        }
    }
}

#[test]
fn enter_gives_the_default_answer() {
    for q in &QUESTIONS {
        let mut h = asked(q);
        let before = session(&h);
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(h.state().dialogs.open_name(), None, "{}: the question closes", q.name);
        assert_ne!(session(&h), before, "{}: {} acts", q.name, q.answers[0]);
    }
}
