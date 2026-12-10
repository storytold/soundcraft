//! `track.move` moves a folder with its members and sets membership from where the track lands, so
//! a folder's members always directly follow it (#2314).

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::folders::{drop_index, track_block};
use soundcraft_model::{Route, TrackId};
use std::sync::Arc;

/// Folder 1 (T1, T2), T3, T4, Folder 2 (T5, T6).
fn session() -> Engine {
    let mut e = Engine::default();
    for name in ["T1", "T2", "T3", "T4", "T5", "T6"] {
        e.execute("track.new", &json!({"name": name})).unwrap();
    }
    e.execute("track.move_to_new_folder", &json!({"tracks": ["T1", "T2"], "name": "Folder 1"})).unwrap();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["T5", "T6"], "name": "Folder 2"})).unwrap();
    e
}

fn id(e: &Engine, name: &str) -> TrackId {
    e.session().track_by_name(name).unwrap().id
}

fn index(e: &Engine, name: &str) -> usize {
    e.session().track_index(id(e, name)).unwrap()
}

fn names(e: &Engine) -> Vec<String> {
    e.session().tracks.iter().map(|t| t.name.clone()).collect()
}

fn parent(e: &Engine, name: &str) -> Option<String> {
    let folder = e.session().track_by_name(name).unwrap().folder?;
    Some(e.session().track(folder).unwrap().name.clone())
}

fn output(e: &Engine, name: &str) -> Route {
    e.session().track_by_name(name).unwrap().mixer.output.clone()
}

fn folder_bus(e: &Engine, folder: &str) -> Route {
    e.session().track_by_name(folder).unwrap().mixer.input.clone()
}

/// Drop `track` just above `before` (or at the end), as the Edit window and Tracks list do.
fn drop_before(e: &mut Engine, track: &str, before: Option<&str>) {
    let at = before.map_or(e.session().tracks.len(), |name| index(e, name));
    let to = drop_index(e.session(), id(e, track), at).expect("a drop away from the track itself moves it");
    e.execute("track.move", &json!({"track": track, "to": to})).unwrap();
}

/// Every folder's descendants directly follow it: the block it heads holds exactly the tracks
/// inside it.
fn assert_blocks_whole(e: &Engine) {
    let s = e.session();
    for folder in s.tracks.iter().filter(|t| t.is_folder()) {
        let inside = s.tracks.iter().filter(|t| soundcraft_engine::folders::is_inside(s, t.id, folder.id)).count();
        assert_eq!(track_block(s, folder.id).unwrap().len(), inside + 1, "{}'s members follow it: {:?}", folder.name, names(e));
    }
}

/// Whether `a` comes before `b` in the track order.
fn before(e: &Engine, a: &str, b: &str) -> bool {
    index(e, a) < index(e, b)
}

#[test]
fn moving_a_folder_brings_its_members_in_order() {
    let mut e = session();
    drop_before(&mut e, "Folder 2", Some("Folder 1"));
    assert!(before(&e, "Folder 2", "T5") && before(&e, "T5", "T6") && before(&e, "T6", "Folder 1"), "{:?}", names(&e));
    assert_eq!(parent(&e, "T5").as_deref(), Some("Folder 2"));
    assert_eq!(parent(&e, "Folder 2"), None, "dropped at the top level, it stays there");
    assert_blocks_whole(&e);

    drop_before(&mut e, "Folder 1", None);
    assert_eq!(names(&e).last().map(String::as_str), Some("T2"), "the folder's last member comes with it: {:?}", names(&e));
    assert!(before(&e, "T4", "Folder 1"));
    assert_blocks_whole(&e);
}

#[test]
fn a_folder_dragged_into_another_nests_with_its_members() {
    let mut e = session();
    drop_before(&mut e, "Folder 2", Some("T2"));
    assert_eq!(parent(&e, "Folder 2").as_deref(), Some("Folder 1"));
    assert_eq!(parent(&e, "T5").as_deref(), Some("Folder 2"));
    assert_eq!(parent(&e, "T6").as_deref(), Some("Folder 2"));
    assert_eq!(output(&e, "Folder 2"), folder_bus(&e, "Folder 1"), "the nested folder now sums into its new parent");
    assert_eq!(output(&e, "T5"), folder_bus(&e, "Folder 2"), "its members still sum into it");
    let outer = track_block(e.session(), id(&e, "Folder 1")).unwrap();
    for name in ["Folder 2", "T5", "T6"] {
        assert!(outer.contains(&index(&e, name)), "{name} sits in Folder 1's block: {:?}", names(&e));
    }
    assert!(before(&e, "T1", "Folder 2") && before(&e, "T6", "T2"), "it landed between T1 and T2: {:?}", names(&e));
    assert_blocks_whole(&e);
}

#[test]
fn a_folder_cannot_land_inside_its_own_block() {
    let mut e = session();
    for inside in ["Folder 2", "T5", "T6"] {
        assert_eq!(drop_index(e.session(), id(&e, "Folder 2"), index(&e, inside)), None, "dropping on {inside} leaves it");
    }
    // A raw index means a place in the list without the folder, so even the folder's own place
    // can't split it from its members.
    for to in 0..12 {
        e.execute("track.move", &json!({"track": "Folder 2", "to": to})).unwrap();
        assert_blocks_whole(&e);
        assert_eq!(parent(&e, "T5").as_deref(), Some("Folder 2"));
    }
    drop_before(&mut e, "Folder 2", Some("T2"));
    let before_bad = e.session_arc();
    let err = e.execute("track.move", &json!({"track": "Folder 1", "to": 0, "folder": "Folder 2"}));
    assert!(err.is_err(), "a folder can't go inside its own member");
    assert!(e.execute("track.move", &json!({"track": "T3", "folder": "T4"})).is_err(), "`folder` must be a folder track");
    assert!(Arc::ptr_eq(&before_bad, &e.session_arc()), "a refused move changes nothing");
}

#[test]
fn dropping_a_member_outside_its_folder_takes_it_out_and_reroutes_it() {
    let mut e = session();
    assert_eq!(output(&e, "T2"), folder_bus(&e, "Folder 1"));
    drop_before(&mut e, "T2", Some("T4"));
    assert_eq!(parent(&e, "T2"), None);
    assert_eq!(output(&e, "T2"), Route::Main, "it leaves the folder's bus with the folder");
    assert!(before(&e, "T3", "T2") && before(&e, "T2", "T4"), "{:?}", names(&e));

    // And the other way: a top-level track dropped among a folder's members joins it.
    drop_before(&mut e, "T3", Some("T6"));
    assert_eq!(parent(&e, "T3").as_deref(), Some("Folder 2"));
    assert_eq!(output(&e, "T3"), folder_bus(&e, "Folder 2"));
    assert_blocks_whole(&e);
}

#[test]
fn folder_param_chooses_the_folder_and_the_nearest_whole_place_in_it() {
    let mut e = session();
    e.execute("track.new", &json!({"kind": "folder", "name": "Empty"})).unwrap();
    // An empty folder has no member to land before, so headless callers name it.
    e.execute("track.move", &json!({"track": "T3", "to": 0, "folder": "Empty"})).unwrap();
    assert_eq!(parent(&e, "T3").as_deref(), Some("Empty"));
    assert_eq!(index(&e, "Empty") + 1, index(&e, "T3"));
    assert_eq!(output(&e, "T3"), folder_bus(&e, "Empty"));

    // An index outside the chosen folder goes to its nearest end.
    e.execute("track.move", &json!({"track": "T4", "to": 0, "folder": "Folder 2"})).unwrap();
    assert_eq!(parent(&e, "T4").as_deref(), Some("Folder 2"));
    assert!(before(&e, "Folder 2", "T4") && before(&e, "T4", "T5"), "{:?}", names(&e));

    // `null` is the top level.
    e.execute("track.move", &json!({"track": "T4", "to": 99, "folder": null})).unwrap();
    assert_eq!(parent(&e, "T4"), None);
    assert_eq!(output(&e, "T4"), Route::Main);
    assert_blocks_whole(&e);
}

#[test]
fn one_undo_step_restores_order_and_membership_and_redo_repeats_it() {
    let mut e = session();
    let (order, outputs) = (names(&e), ["Folder 2", "T5", "T6"].map(|n| output(&e, n)));
    drop_before(&mut e, "Folder 2", Some("T2"));
    let nested = names(&e);
    assert!(e.undo());
    assert_eq!(names(&e), order);
    assert_eq!(parent(&e, "Folder 2"), None);
    assert_eq!(["Folder 2", "T5", "T6"].map(|n| output(&e, n)), outputs);
    assert!(e.redo());
    assert_eq!(names(&e), nested);
    assert_eq!(parent(&e, "Folder 2").as_deref(), Some("Folder 1"));
}

#[test]
fn a_move_that_changes_nothing_adds_no_undo_step() {
    let mut e = session();
    let label = e.undo_label().map(str::to_owned);
    let doc = e.session_arc();
    let to = index(&e, "T3");
    e.execute("track.move", &json!({"track": "T3", "to": to})).unwrap();
    assert!(Arc::ptr_eq(&doc, &e.session_arc()));
    assert_eq!(e.undo_label().map(str::to_owned), label);
}

#[test]
fn a_session_with_split_folders_is_put_in_order_when_opened() {
    let e = session();
    // A folder moved alone by an older build: Folder 1 now sits after T3, apart from its members.
    let mut split = e.session().clone();
    let folder = split.tracks.remove(index(&e, "Folder 1"));
    let at = split.tracks.iter().position(|t| t.name == "T3").unwrap() + 1;
    split.tracks.insert(at, folder);

    let mut opened = Engine::default();
    opened.replace_session(split);
    assert_blocks_whole(&opened);
    assert!(before(&opened, "Folder 1", "T1") && before(&opened, "T1", "T2"), "members follow it in order: {:?}", names(&opened));
    assert!(before(&opened, "T3", "Folder 1") && before(&opened, "T2", "T4"), "the folder keeps its own place: {:?}", names(&opened));
    assert!(!opened.is_dirty() && !opened.can_undo(), "opening is not an edit");
}

#[test]
fn a_cyclic_folder_chain_keeps_every_track_when_opened_and_moved() {
    let e = session();
    let mut cyclic = e.session().clone();
    let (f1, f2) = (id(&e, "Folder 1"), id(&e, "Folder 2"));
    cyclic.track_mut(f1).unwrap().folder = Some(f2);
    cyclic.track_mut(f2).unwrap().folder = Some(f1);
    let mut opened = Engine::default();
    opened.replace_session(cyclic);
    let mut sorted = names(&opened);
    sorted.sort();
    let mut expected = names(&e);
    expected.sort();
    assert_eq!(sorted, expected, "no track is lost or doubled");
    for to in 0..10 {
        opened.execute("track.move", &json!({"track": "Folder 1", "to": to})).unwrap();
        assert_eq!(opened.session().tracks.len(), expected.len());
    }
}
