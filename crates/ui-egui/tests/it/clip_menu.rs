//! Regression: the clip context menu must stay open while the pointer moves onto it, so its
//! Delete item can be used. It used to vanish once the pointer left the lane, because the lane
//! returned early (no hover position) before the menu was drawn. A right-click on a clip of the
//! edit selection acts on the whole selection (#1191).

use egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use soundcraft_ui_egui::{Services, SoundApp};

/// One UI frame, with queued synthetic pointer input applied first (as the control channel does).
fn step(h: &mut Harness<'_, SoundApp>) {
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    *h.input_mut() = raw;
    h.step();
}

fn press(h: &mut Harness<'_, SoundApp>, x: f32, y: f32, button: PointerButton) {
    let pos = pos2(x, y);
    let s = &mut h.state_mut().synthetic;
    s.push(Event::PointerMoved(pos));
    s.push(Event::PointerButton { pos, button, pressed: true, modifiers: Modifiers::NONE });
    s.push(Event::PointerButton { pos, button, pressed: false, modifiers: Modifiers::NONE });
}

fn clip_count(h: &Harness<'_, SoundApp>, track: &str) -> usize {
    let s = h.state().engine.session();
    s.tracks.iter().find(|t| t.name == track).map_or(0, |t| t.clips().len())
}

fn kick_clip_count(h: &Harness<'_, SoundApp>) -> usize {
    clip_count(h, "Kick")
}

fn demo() -> Harness<'static, SoundApp> {
    let engine = soundcraft_engine::demo::demo_engine();
    let app = SoundApp::new(engine, None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1600.0, 1000.0))
        .with_pixels_per_point(2.0)
        .build_ui_state(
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

/// Selects the whole session on `tracks`, as a drag across their clips does.
fn select_all_of(h: &mut Harness<'_, SoundApp>, tracks: &[&str]) {
    h.state_mut().engine.execute("edit.select", &serde_json::json!({"tracks": tracks, "start": 0, "end": 48_000 * 600})).unwrap();
}

/// Right-clicks the Kick clip and lets its menu open.
fn open_kick_menu(h: &mut Harness<'_, SoundApp>) {
    press(h, 880.0, 240.0, PointerButton::Secondary);
    for _ in 0..10 {
        step(h);
    }
}

/// The open menu's shortcut and centre. The shortcut has its own accessibility property.
fn menu_item(h: &Harness<'_, SoundApp>, item: &str) -> (Option<String>, Pos2) {
    // Ask the newly laid-out menu where the item is instead of pinning coordinates that change with egui's item metrics.
    h.query_all_by_label_contains(item)
        .find(|n| n.accesskit_node().label().as_deref() == Some(item))
        .map(|n| (n.accesskit_node().data().keyboard_shortcut().map(str::to_owned), n.rect().center()))
        .unwrap_or_else(|| panic!("no clip menu item named {item}"))
}

/// Right-clicks the Kick clip and clicks `item` in its menu, moving onto the item first as a real pointer would.
fn kick_menu(h: &mut Harness<'_, SoundApp>, item: &str) {
    open_kick_menu(h);
    let (_, at) = menu_item(h, item);
    h.state_mut().synthetic.push(Event::PointerMoved(at));
    for _ in 0..10 {
        step(h);
    }
    press(h, at.x, at.y, PointerButton::Primary);
    for _ in 0..15 {
        step(h);
    }
}

/// Moving the pointer from a right-clicked clip onto the menu's Delete item keeps the menu open; clicking Delete
/// removes one Kick clip.
#[test]
fn clip_menu_stays_open_while_moving_onto_delete() {
    let mut h = demo();
    let before = kick_clip_count(&h);
    assert!(before > 0, "the demo session should have a recorded Kick clip");

    kick_menu(&mut h, "Delete");

    assert_eq!(kick_clip_count(&h), before - 1, "clicking Delete in the clip menu should remove the clip");
}

/// Delete on a clip of a drag selection clears the whole selection, as Edit > Clear does, in one undo step (#1191).
#[test]
fn delete_on_a_selected_clip_clears_the_whole_selection() {
    let mut h = demo();
    let (kick, snare) = (clip_count(&h, "Kick"), clip_count(&h, "Snare"));
    assert!(snare > 1, "the demo session should have several Snare clips");
    select_all_of(&mut h, &["Kick", "Snare"]);

    kick_menu(&mut h, "Delete");

    assert_eq!((clip_count(&h, "Kick"), clip_count(&h, "Snare")), (0, 0), "every selected clip should be cleared");
    h.state_mut().engine.execute("edit.undo", &serde_json::json!({})).unwrap();
    assert_eq!((clip_count(&h, "Kick"), clip_count(&h, "Snare")), (kick, snare), "one undo should bring them all back");
}

/// A clip outside the selection is still deleted on its own, and the selection's clips stay.
#[test]
fn delete_on_a_clip_outside_the_selection_removes_only_that_clip() {
    let mut h = demo();
    let (kick, snare) = (clip_count(&h, "Kick"), clip_count(&h, "Snare"));
    select_all_of(&mut h, &["Snare"]);

    kick_menu(&mut h, "Delete");

    assert_eq!((clip_count(&h, "Kick"), clip_count(&h, "Snare")), (kick - 1, snare));
}

/// With clips selected one by one (Grabber shift-click), Delete removes exactly those clips, not the other clips
/// their span covers.
#[test]
fn delete_on_selected_clips_keeps_the_unselected_clips_between_them() {
    let mut h = demo();
    let ids = |h: &Harness<'_, SoundApp>, track: &str| -> Vec<u64> {
        let s = h.state().engine.session();
        s.tracks.iter().filter(|t| t.name == track).flat_map(|t| t.clips()).map(|c| c.id.0).collect()
    };
    let (kick, snare) = (ids(&h, "Kick"), ids(&h, "Snare"));
    let last_snare = *snare.last().unwrap();
    let clips: Vec<u64> = kick.iter().copied().chain([last_snare]).collect();
    h.state_mut().engine.execute("edit.select", &serde_json::json!({ "clips": clips })).unwrap();

    kick_menu(&mut h, "Delete");

    assert!(ids(&h, "Kick").is_empty(), "the selected Kick clips should be removed");
    let left: Vec<u64> = snare.iter().copied().filter(|id| *id != last_snare).collect();
    assert_eq!(ids(&h, "Snare"), left, "only the selected Snare clip should be removed");
}

/// Selected clips are deleted even when the track selection was emptied after selecting them (Edit > Selection >
/// Remove Edit from Top keeps the clip selection).
#[test]
fn delete_on_selected_clips_works_without_a_track_selection() {
    let mut h = demo();
    let kick = clip_count(&h, "Kick");
    let clips: Vec<u64> = {
        let s = h.state().engine.session();
        s.tracks.iter().filter(|t| t.name == "Kick").flat_map(|t| t.clips()).map(|c| c.id.0).collect()
    };
    let e = &mut h.state_mut().engine;
    e.execute("edit.select", &serde_json::json!({ "clips": clips })).unwrap();
    e.execute("edit.remove_selection_top", &serde_json::json!({})).unwrap();
    assert!(e.session().edit.selected_tracks.is_empty() && !e.session().edit.selected_clips.is_empty());

    kick_menu(&mut h, "Delete");

    assert_eq!(clip_count(&h, "Kick"), kick - clips.len(), "the selected Kick clips should be removed");
}

/// The menu's other entries act on the whole selection too.
#[test]
fn mute_on_a_selected_clip_mutes_every_selected_clip() {
    let mut h = demo();
    select_all_of(&mut h, &["Kick", "Snare"]);

    kick_menu(&mut h, "Mute/Unmute");

    let s = h.state().engine.session();
    let clips: Vec<_> = s.tracks.iter().filter(|t| t.name == "Kick" || t.name == "Snare").flat_map(|t| t.clips()).collect();
    assert!(clips.len() > 2);
    assert!(clips.iter().all(|c| c.muted), "every selected clip should be muted");
}

/// Clicks the Kick clip where its menu opens with `tool`: the Selector puts the insertion point in the clip under the
/// pointer, the Grabber selects that clip.
fn click_kick_with(h: &mut Harness<'_, SoundApp>, tool: &str) {
    h.state_mut().engine.execute("edit.tool", &serde_json::json!({ "tool": tool })).unwrap();
    press(h, 880.0, 240.0, PointerButton::Primary);
    for _ in 0..10 {
        step(h);
    }
}

fn kick_clips(h: &Harness<'_, SoundApp>) -> Vec<(i64, i64)> {
    let s = h.state().engine.session();
    s.tracks.iter().filter(|t| t.name == "Kick").flat_map(|t| t.clips()).map(|c| (c.start, c.end())).collect()
}

/// Separate in the clip menu splits the clicked clip at the insertion point, as Edit > Separate does (#1678).
#[test]
fn separate_in_the_clip_menu_splits_the_clip_at_the_insertion_point() {
    let mut h = demo();
    let before = kick_clips(&h);
    click_kick_with(&mut h, "selector");
    let sel = h.state().engine.session().edit.selection;
    let at = sel.start;
    assert!(sel.is_empty() && before.iter().any(|&(s, e)| s < at && at < e), "the click should put the insertion point inside a Kick clip");

    kick_menu(&mut h, "Separate");

    let after = kick_clips(&h);
    assert_eq!(after.len(), before.len() + 1, "the clicked Kick clip should be split in two");
    assert!(after.iter().any(|c| c.1 == at) && after.iter().any(|c| c.0 == at), "the pieces should meet at the insertion point");
}

/// An item shows its shortcut only where pressing the shortcut does what clicking the item does: not on a clip outside
/// the selection, which the item acts on alone while the shortcut acts on the selection, and not for Delete on selected
/// clips, which it removes by id while the shortcut clears their span, other material in it included.
#[test]
fn clip_menu_shows_a_shortcut_only_where_it_does_the_same() {
    let shows = |h: &Harness<'_, SoundApp>, item: &str| menu_item(h, item).0.is_some_and(|key| !key.is_empty());
    let menu_after = |select: &dyn Fn(&mut Harness<'_, SoundApp>)| {
        let mut h = demo();
        select(&mut h);
        open_kick_menu(&mut h);
        h
    };
    let range_over = |track: &'static str| {
        move |h: &mut Harness<'_, SoundApp>| {
            let params = serde_json::json!({"tracks": [track], "start": 0, "end": 48_000 * 600});
            h.state_mut().engine.execute("edit.select", &params).unwrap();
        }
    };

    let h = menu_after(&range_over("Kick"));
    assert!(shows(&h, "Edit Lock/Unlock") && shows(&h, "Delete"), "a range over the clicked clip acts as the shortcuts do");
    let h = menu_after(&range_over("Snare"));
    assert!(!shows(&h, "Edit Lock/Unlock") && !shows(&h, "Delete"), "a clip outside the selection acts alone");
    let h = menu_after(&|h: &mut Harness<'_, SoundApp>| click_kick_with(h, "selector"));
    assert!(shows(&h, "Edit Lock/Unlock"), "an insertion point in the clicked clip aims a shortcut at that clip alone");
    assert!(!shows(&h, "Delete"), "Delete clears the clicked clip's span, its shortcut removes the clip by id");
    let h = menu_after(&|h: &mut Harness<'_, SoundApp>| {
        let s = h.state().engine.session();
        let kick: Vec<u64> = s.tracks.iter().filter(|t| t.name == "Kick").flat_map(|t| t.clips()).map(|c| c.id.0).collect();
        h.state_mut().engine.execute("edit.select", &serde_json::json!({ "clips": kick })).unwrap();
    });
    assert!(shows(&h, "Edit Lock/Unlock") && !shows(&h, "Delete"), "Delete removes selected clips by id");
    let h = menu_after(&|h: &mut Harness<'_, SoundApp>| click_kick_with(h, "grabber"));
    assert_eq!(h.state().engine.session().edit.selected_clips.len(), 1, "the Grabber click should select the clicked clip");
    assert!(!shows(&h, "Delete"), "Delete removes the selected clip by id, its shortcut clears the clip's span");
}

/// Batch Rename Clips takes the whole selection from a clip in it, and the clicked clip alone from one outside it.
#[test]
fn batch_rename_takes_the_clips_the_menu_acts_on() {
    for (selected, more) in [(&["Kick", "Snare"][..], true), (&["Snare"][..], false)] {
        let mut h = demo();
        select_all_of(&mut h, selected);
        let snares = clip_count(&h, "Snare");
        kick_menu(&mut h, "Batch Rename Clips…");
        assert_eq!(h.state().dialogs.open_name(), Some("batch_rename_clips"));
        let wanted = if more { kick_clip_count(&h) + snares } else { 1 };
        h.get_by_label_contains(&format!("Clips to rename: {wanted} "));
    }
}

/// The edit toolbar and the floating Transport window both open the Play menu.
#[test]
fn either_play_menu_draws_loop_playback_and_clicking_its_label_toggles_it() {
    use egui::accesskit::Role;
    for floating in [false, true] {
        let mut h = demo();
        h.state_mut().ui.show_transport = floating;
        for _ in 0..6 {
            step(&mut h);
        }
        let plays: Vec<_> = h.query_all_by_role_and_label(Role::Button, "Play").map(|node| node.rect().center()).collect();
        assert_eq!(plays.len(), if floating { 2 } else { 1 });
        let play = plays.into_iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        press(&mut h, play.x, play.y, PointerButton::Secondary);
        for _ in 0..10 {
            step(&mut h);
        }
        let check = h.get_by_role_and_label(Role::CheckBox, "Loop Playback").rect();
        let label = h
            .output()
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == "Loop Playback" && !t.galley.elided => {
                    Some(t.visual_bounding_rect().intersect(shape.clip_rect))
                }
                _ => None,
            })
            .expect("Loop Playback is painted beside its checkbox");
        assert!(
            label.is_positive() && check.y_range().contains(label.center().y) && label.left() > check.left(),
            "label {label:?}, checkbox {check:?}"
        );
        let before = h.state().engine.session().edit.loop_playback;
        press(&mut h, label.center().x, label.center().y, PointerButton::Primary);
        for _ in 0..4 {
            step(&mut h);
        }
        assert_ne!(h.state().engine.session().edit.loop_playback, before);
    }
}
