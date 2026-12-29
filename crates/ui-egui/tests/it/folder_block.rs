//! Dragging the blocks on a closed folder's lane in the Edit window (#3102).
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, accesskit::Role, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_engine::cmd::folder_block::{Block, blocks};
use soundcraft_model::{Session, TrackId};
use soundcraft_time::Samples;
use soundcraft_ui_egui::{Services, SoundApp};

/// The demo session with Kick, Snare and Hats in a closed folder, "Drums".
fn edit(tool: &str) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("track.move_to_new_folder", json!({"tracks": ["Kick", "Snare", "Hats"], "name": "Drums"})).unwrap();
    app.run("track.folder_toggle", json!({"track": "Drums", "open": false})).unwrap();
    app.run("window.edit", json!({})).unwrap();
    app.run("edit.mode", json!({"mode": "slip"})).unwrap();
    app.run("edit.tool", json!({"tool": tool})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1300.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(5);
    h
}

fn drums(s: &Session) -> TrackId {
    s.track_by_name("Drums").unwrap().id
}

fn first(h: &Harness<'_, SoundApp>) -> Block {
    let s = h.state().engine.session();
    blocks(s, drums(s)).remove(0)
}

fn lane(h: &Harness<'_, SoundApp>) -> Rect {
    h.get_by_role_and_label(Role::Image, "Drums clip preview").rect()
}

fn x(h: &Harness<'_, SoundApp>, at: Samples) -> f32 {
    let zoom = &h.state().engine.session().edit.zoom;
    lane(h).min.x + ((at - zoom.scroll) as f64 / zoom.samples_per_px) as f32
}

fn hold(h: &mut Harness<'_, SoundApp>, from: Pos2, to: Pos2) {
    h.event(Event::PointerMoved(from));
    h.run_steps(2);
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for part in 1..=4 {
        h.event(Event::PointerMoved(from + (to - from) * (part as f32 / 4.0)));
        h.run_steps(1);
    }
}

fn drag(h: &mut Harness<'_, SoundApp>, from: Pos2, to: Pos2) {
    hold(h, from, to);
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
}

fn starts(s: &Session) -> Vec<(u64, Samples, Samples)> {
    s.tracks.iter().flat_map(|t| t.clips()).map(|c| (c.id.0, c.start, c.end())).collect()
}

#[test]
fn dragging_a_block_moves_every_clip_in_it_and_one_undo_puts_them_back() {
    for tool in ["grabber", "smart"] {
        let mut h = edit(tool);
        let (block, before) = (first(&h), starts(h.state().engine.session()));
        assert!(block.clips.len() >= 3, "the block spans the folder's tracks: {block:?}");
        // The lower half, where the Smart tool moves.
        let from = pos2(x(&h, block.range.start) + 40.0, lane(&h).max.y - 6.0);
        drag(&mut h, from, from + vec2(60.0, 0.0));
        let spp = h.state().engine.session().edit.zoom.samples_per_px;
        let moved = starts(h.state().engine.session());
        let by: Vec<Samples> = before.iter().zip(&moved).filter(|(b, _)| block.clips.iter().any(|c| c.0 == b.0)).map(|(b, m)| m.1 - b.1).collect();
        assert!(by.iter().all(|d| *d == by[0]) && (by[0] as f64 - 60.0 * spp).abs() <= spp, "{tool}: {by:?}");
        let s = h.state().engine.session();
        let outside = |v: &[(u64, Samples, Samples)]| {
            v.iter()
                .filter(|c| s.find_clip(soundcraft_model::ClipId(c.0)).is_some_and(|(t, _)| s.track(t).is_some_and(|t| t.folder.is_none())))
                .copied()
                .collect::<Vec<_>>()
        };
        assert_eq!(outside(&before), outside(&moved), "{tool}: tracks outside the folder stay");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(starts(h.state().engine.session()), before, "{tool}: one undo");
    }
}

#[test]
fn dragging_an_edge_trims_the_clips_there_and_escape_lets_go() {
    let mut h = edit("smart");
    let (block, before) = (first(&h), starts(h.state().engine.session()));
    let from = pos2(x(&h, block.range.start) + 2.0, lane(&h).center().y);
    hold(&mut h, from, from + vec2(30.0, 0.0));
    assert_eq!(starts(h.state().engine.session()), before, "nothing changes until the release");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    h.event(Event::PointerButton { pos: from + vec2(30.0, 0.0), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(starts(h.state().engine.session()), before, "Escape cancels");
    drag(&mut h, from, from + vec2(30.0, 0.0));
    let after = starts(h.state().engine.session());
    for (b, a) in before.iter().zip(&after) {
        let on_edge = block.clips.iter().any(|c| c.0 == b.0) && b.1 == block.range.start;
        assert_eq!(a.1 > b.1, on_edge, "{b:?} {a:?}");
        assert_eq!(a.2, b.2, "ends stay");
    }
    assert!(h.state().ui.status.starts_with("Trimmed"), "{}", h.state().ui.status);
}

#[test]
fn alt_copies_the_block_and_spot_mode_asks_where_an_edge_goes() {
    let mut h = edit("grabber");
    let (block, before) = (first(&h), starts(h.state().engine.session()));
    let from = pos2(x(&h, block.range.start) + 40.0, lane(&h).max.y - 6.0);
    let to = from + vec2(60.0, 0.0);
    h.event(Event::ModifiersChanged(Modifiers::ALT));
    hold(&mut h, from, to);
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::ALT });
    h.run_steps(3);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    assert!(h.state().ui.status.starts_with("Copied"), "{}", h.state().ui.status);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(starts(h.state().engine.session()), before);

    h.state_mut().run("edit.mode", json!({"mode": "spot"})).unwrap();
    h.state_mut().run("edit.tool", json!({"tool": "trim"})).unwrap();
    h.run_steps(2);
    let from = pos2(x(&h, block.range.start) + 2.0, lane(&h).center().y);
    drag(&mut h, from, from + vec2(30.0, 0.0));
    assert_eq!(starts(h.state().engine.session()), before, "nothing moves before OK");
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    assert!(h.state().ui.status.starts_with("Trimmed"), "{}", h.state().ui.status);
}

#[test]
fn a_drag_is_cancelled_when_a_clip_inside_the_block_changed() {
    let mut h = edit("grabber");
    let block = first(&h);
    let from = pos2(x(&h, block.range.start) + 40.0, lane(&h).max.y - 6.0);

    // A clip that doesn't reach the block's edges gets shorter during the drag: the block's own range stays.
    let s = h.state().engine.session();
    let inner = block.clips.iter().find(|id| s.find_clip(**id).is_some_and(|(_, c)| c.start > block.range.start && c.end() < block.range.end));
    let Some(inner) = inner.copied() else { panic!("no clip inside {block:?}") };
    let to = from + vec2(60.0, 0.0);
    hold(&mut h, from, to);
    let end = h.state().engine.session().find_clip(inner).unwrap().1.end();
    h.state_mut().run("edit.trim_clip", json!({"clip": inner.0, "end": end - 500})).unwrap();
    let before = starts(h.state().engine.session());
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
    assert_eq!(starts(h.state().engine.session()), before);
    assert!(h.state().ui.status.contains("changed"), "{}", h.state().ui.status);
}

#[test]
fn a_block_with_a_locked_clip_stays_and_says_why() {
    let mut h = edit("grabber");
    let block = first(&h);
    h.state_mut().run("clip.edit_lock", json!({"clips": [block.clips[1].0]})).unwrap();
    let before = starts(h.state().engine.session());
    let from = pos2(x(&h, block.range.start) + 40.0, lane(&h).max.y - 6.0);
    drag(&mut h, from, from + vec2(60.0, 0.0));
    assert_eq!(starts(h.state().engine.session()), before);
    assert!(h.state().ui.status.contains("locked"), "{}", h.state().ui.status);
}

/// Drags the first block's body right by 60 points in Spot mode. Returns the block as it was.
fn spot_move(h: &mut Harness<'_, SoundApp>) -> Block {
    let block = first(h);
    h.state_mut().run("edit.mode", json!({"mode": "spot"})).unwrap();
    h.run_steps(2);
    let from = pos2(x(h, block.range.start) + 40.0, lane(h).max.y - 6.0);
    drag(h, from, from + vec2(60.0, 0.0));
    block
}

fn field(h: &Harness<'_, SoundApp>, label: &str) -> String {
    h.get_by_role_and_label(Role::TextInput, label).value().unwrap_or_default()
}

/// The first clip of a block may end before the block does (#3111).
#[test]
fn spot_mode_shows_and_sets_the_whole_blocks_end_when_it_moves() {
    let mut h = edit("grabber");
    // The first clip ends before the rest of its block does.
    let (id, end) = {
        let (s, block) = (h.state().engine.session(), first(&h));
        let c = block.clips.iter().filter_map(|id| s.find_clip(*id)).min_by_key(|(_, c)| c.start).unwrap().1;
        (c.id.0, c.end())
    };
    h.state_mut().run("edit.trim_clip", json!({"clip": id, "end": end - 96_000})).unwrap();
    let before = starts(h.state().engine.session());
    let block = spot_move(&mut h);
    let s = h.state().engine.session_arc();
    let len = block.range.end - block.range.start;
    let earliest = block.clips.iter().filter_map(|id| s.find_clip(*id)).min_by_key(|(_, c)| c.start).unwrap().1;
    assert_ne!(earliest.end(), block.range.end, "the fixture needs a first clip that ends early");
    assert!(h.query_by_role_and_label(Role::TextInput, "Sync Point").is_none(), "a block has none");
    let at = |text: String| s.parse_position(&text, s.edit.main_counter).unwrap();
    let (start, end) = (at(field(&h, "Start")), at(field(&h, "End")));
    let round = 4_800;
    assert!((end - start - len).abs() < round && start > block.range.start, "{start}..{end}, the block is {len} long");

    let to = s.format_position(block.range.end + 96_000, s.edit.main_counter);
    let want = at(to.clone());
    h.get_by_role_and_label(Role::TextInput, "End").focus();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.event(Event::Text(to));
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    let by = want - block.range.end;
    let after = starts(h.state().engine.session());
    for (id, start, end) in &before {
        let moved = if block.clips.iter().any(|c| c.0 == *id) { by } else { 0 };
        assert!(after.contains(&(*id, start + moved, end + moved)), "clip {id}: {after:?}");
    }
}

/// A clip locked while the dialog is open: nothing moves, so the block stays in line.
#[test]
fn a_clip_locked_while_the_spot_dialog_is_open_keeps_the_whole_block() {
    let mut h = edit("grabber");
    let block = spot_move(&mut h);
    h.state_mut().run("clip.edit_lock", json!({"clips": [block.clips[1].0]})).unwrap();
    let before = starts(h.state().engine.session());
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    assert_eq!(starts(h.state().engine.session()), before);
    assert!(h.state().ui.status.contains("locked"), "{}", h.state().ui.status);
}
