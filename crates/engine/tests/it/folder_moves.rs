//! `track.move` moves a folder with its members and sets membership from where the track lands, so
//! a folder's members always directly follow it (#2314).

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::folders::{dragged_tracks, drop_index, track_block};
use soundcraft_model::{Route, TrackId};
use soundcraft_time::Range;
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

fn input(e: &Engine, name: &str) -> Route {
    e.session().track_by_name(name).unwrap().mixer.input.clone()
}

fn send(e: &Engine, name: &str) -> Route {
    e.session().track_by_name(name).unwrap().mixer.sends[0].as_ref().unwrap().target.clone()
}

fn folder_bus(e: &Engine, folder: &str) -> Route {
    input(e, folder)
}

fn folder_bus_name(e: &Engine, folder: &str) -> String {
    let Route::Bus(bus) = folder_bus(e, folder) else { panic!("{folder} hears no bus") };
    e.session().bus(bus).unwrap().name.clone()
}

/// Drop `track` just above `before` (or at the end), as the Edit window and Tracks list do.
fn drop_before(e: &mut Engine, track: &str, before: Option<&str>) {
    let at = before.map_or(e.session().tracks.len(), |name| index(e, name));
    let to = drop_index(e.session(), &[id(e, track)], at).expect("a drop away from the track itself moves it");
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
        assert_eq!(drop_index(e.session(), &[id(&e, "Folder 2")], index(&e, inside)), None, "dropping on {inside} leaves it");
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

#[test]
fn moving_one_folder_of_a_cycle_leaves_the_other_folders_members_in_it() {
    let mut e = Engine::default();
    for (name, kind) in [("F1", "folder"), ("F2", "folder"), ("T1", "audio")] {
        e.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
    }
    let mut cyclic = e.session().clone();
    let (f1, f2, t1) = (id(&e, "F1"), id(&e, "F2"), id(&e, "T1"));
    cyclic.track_mut(f1).unwrap().folder = Some(f2);
    cyclic.track_mut(f2).unwrap().folder = Some(f1);
    cyclic.track_mut(t1).unwrap().folder = Some(f1);
    e.replace_session(cyclic);
    assert!(before(&e, "F2", "T1"), "T1 shows after F2: {:?}", names(&e));
    e.execute("track.move", &json!({"track": "F2", "to": 10})).unwrap();
    assert_eq!(parent(&e, "T1"), Some("F1".into()), "T1 belongs to F1, not to the folder that moved: {:?}", names(&e));
    assert_eq!(e.session().tracks.len(), 3);
}

#[test]
fn folders_that_hold_each_other_all_move_into_a_new_folder_with_the_rest() {
    let mut e = session();
    let mut cyclic = e.session().clone();
    let (f1, f2) = (id(&e, "Folder 1"), id(&e, "Folder 2"));
    cyclic.track_mut(f1).unwrap().folder = Some(f2);
    cyclic.track_mut(f2).unwrap().folder = Some(f1);
    e.replace_session(cyclic);
    e.execute("track.move_to_new_folder", &json!({"tracks": ["Folder 1", "Folder 2", "T1", "T3"], "name": "New"})).unwrap();
    assert_eq!(["Folder 1", "Folder 2", "T1", "T3"].map(|t| parent(&e, t).unwrap()), ["New", "New", "Folder 1", "New"]);
    assert_blocks_whole(&e);
}

#[test]
fn a_duplicated_folder_lands_after_its_members() {
    let mut e = session();
    e.execute("track.duplicate", &json!({"tracks": ["Folder 1"]})).unwrap();
    assert_blocks_whole(&e);
    assert!(before(&e, "T2", "Folder 1.dup") && before(&e, "Folder 1.dup", "T3"), "{:?}", names(&e));
    assert_eq!(parent(&e, "T1").as_deref(), Some("Folder 1"), "the members stay with the original");
}

/// Also when an Aux Input hears the folder's bus too, for parallel compression.
#[test]
fn a_duplicated_folder_does_not_play_the_members_a_second_time() {
    let mut e = soundcraft_engine::demo::demo_engine();
    e.execute("track.new", &json!({"name": "Parallel", "kind": "aux"})).unwrap();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    e.execute("track.input", &json!({"tracks": ["Parallel"], "input": "Drums Bus"})).unwrap();
    let from = e.session().track_by_name("Kick").unwrap().clips()[0].start;
    let mix = |e: &Engine| soundcraft_mix::render_range(e.session(), Range::new(from, from + 24_000), 512);
    let before = mix(&e);
    e.execute("track.duplicate", &json!({"tracks": ["Drums"]})).unwrap();
    assert_eq!(mix(&e), before);
}

/// Or a track moved into the copy would play through both.
#[test]
fn the_copy_of_an_empty_folder_has_a_bus_of_its_own() {
    let mut e = session();
    e.execute("track.new", &json!({"name": "Empty", "kind": "folder"})).unwrap();
    e.execute("track.duplicate", &json!({"tracks": ["Empty"]})).unwrap();
    assert_ne!(folder_bus(&e, "Empty.dup"), folder_bus(&e, "Empty"));
}

#[test]
fn copies_of_a_folders_members_go_into_the_copy_of_the_folder() {
    let mut e = session();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["Folder 1"], "name": "Outer"})).unwrap();
    e.execute("track.duplicate", &json!({"tracks": ["T1", "Outer", "Folder 1"]})).unwrap();
    assert_blocks_whole(&e);
    let places = [("Folder 1", "Outer"), ("T1", "Folder 1"), ("T2", "Folder 1"), ("Folder 1.dup", "Outer.dup"), ("T1.dup", "Folder 1.dup")];
    for (track, folder) in places {
        assert_eq!(parent(&e, track).as_deref(), Some(folder), "{track}");
        assert_eq!(output(&e, track), folder_bus(&e, folder), "{track} plays into {folder}");
    }
}

/// `Folder 1` lies in `Outer` and hears its bus, which `T1` plays into.
fn session_with_a_folder_on_the_bus_of_its_parent() -> Engine {
    let mut e = session();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["Folder 1"], "name": "Outer"})).unwrap();
    e.execute("track.input", &json!({"tracks": ["Folder 1"], "input": "Outer Bus"})).unwrap();
    e.execute("track.output", &json!({"tracks": ["T1"], "output": "Outer Bus"})).unwrap();
    e
}

/// Here the inner folder hears the bus of the outer one, so the track plays through both.
#[test]
fn folders_that_hear_one_bus_still_do_in_their_copies() {
    let mut e = session_with_a_folder_on_the_bus_of_its_parent();
    e.execute("track.duplicate", &json!({"tracks": ["Outer", "Folder 1", "T1"]})).unwrap();
    assert_ne!(folder_bus(&e, "Outer.dup"), folder_bus(&e, "Outer"));
    assert_eq!(folder_bus(&e, "Folder 1.dup"), folder_bus(&e, "Outer.dup"));
    assert_eq!(output(&e, "T1.dup"), folder_bus(&e, "Outer.dup"));
}

/// Also when they don't play into it: a send into the folder, and an Aux Input in it that hears it.
#[test]
fn sends_and_inputs_of_a_folders_members_go_to_the_copy_with_them() {
    let mut e = session();
    e.execute("track.output", &json!({"tracks": ["T1"], "output": "main"})).unwrap();
    e.execute("mix.send", &json!({"track": "T1", "slot": 0, "bus": "Folder 1 Bus"})).unwrap();
    e.execute("track.new", &json!({"name": "Crush", "kind": "aux"})).unwrap();
    drop_before(&mut e, "Crush", Some("T2"));
    e.execute("track.input", &json!({"tracks": ["Crush"], "input": "Folder 1 Bus"})).unwrap();
    e.execute("track.duplicate", &json!({"tracks": ["Folder 1", "T1", "Crush"]})).unwrap();
    for (suffix, folder) in [("", "Folder 1"), (".dup", "Folder 1.dup")] {
        assert_eq!(send(&e, &format!("T1{suffix}")), folder_bus(&e, folder));
        assert_eq!(input(&e, &format!("Crush{suffix}")), folder_bus(&e, folder));
    }
}

/// A send plays into the folder as an output does.
#[test]
fn the_copy_of_a_folder_that_its_tracks_only_send_to_has_a_bus_of_its_own() {
    let mut e = session();
    e.execute("track.output", &json!({"tracks": ["T1", "T2"], "output": "main"})).unwrap();
    e.execute("mix.send", &json!({"track": "T1", "slot": 0, "bus": "Folder 1 Bus"})).unwrap();
    e.execute("track.duplicate", &json!({"tracks": ["Folder 1"]})).unwrap();
    assert_ne!(folder_bus(&e, "Folder 1.dup"), folder_bus(&e, "Folder 1"));
}

/// A bus is found by its name without case.
#[test]
fn folders_whose_names_differ_only_in_case_have_a_bus_each() {
    let mut e = session();
    e.execute("track.new", &json!({"name": "FOLDER 1", "kind": "folder"})).unwrap();
    assert_ne!(folder_bus(&e, "FOLDER 1"), folder_bus(&e, "Folder 1"));
}

#[test]
fn a_copied_track_whose_folder_is_not_copied_stays_with_the_original() {
    let mut e = session();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["Folder 1"], "name": "Outer"})).unwrap();
    e.execute("track.output", &json!({"tracks": ["T1"], "output": "Outer Bus"})).unwrap();
    e.execute("track.duplicate", &json!({"tracks": ["Outer", "T1"]})).unwrap();
    assert_eq!(parent(&e, "T1.dup").as_deref(), Some("Folder 1"));
    assert_eq!(output(&e, "T1.dup"), folder_bus(&e, "Outer"));
}

/// Like the copy of an Aux Input.
#[test]
fn the_copy_of_a_folder_that_only_other_tracks_feed_hears_them_too() {
    let mut e = session();
    e.execute("track.new", &json!({"name": "Return", "kind": "folder"})).unwrap();
    e.execute("track.output", &json!({"tracks": ["T3"], "output": "Return Bus"})).unwrap();
    e.execute("track.duplicate", &json!({"tracks": ["Return"]})).unwrap();
    assert_eq!(folder_bus(&e, "Return.dup"), folder_bus(&e, "Return"));
}

/// An effect return, and its copy that hears the same bus.
fn session_with_two_returns() -> Engine {
    let mut e = session();
    e.execute("track.new", &json!({"name": "Return", "kind": "folder"})).unwrap();
    e.execute("track.output", &json!({"tracks": ["T3"], "output": "Return Bus"})).unwrap();
    e.execute("track.duplicate", &json!({"tracks": ["Return"]})).unwrap();
    e
}

/// Whatever its number or its case. A name that the user gave it stays.
#[test]
fn a_bus_that_two_folders_hear_is_renamed_with_the_one_it_has_its_name_from() {
    for (given, after) in [("Return Bus", "Reverb Bus"), ("Return Bus 2", "Reverb Bus"), ("return bus", "Reverb Bus"), ("Strings", "Strings")] {
        let mut e = session_with_two_returns();
        e.execute("setup.io", &json!({"action": "rename_bus", "name": "Return Bus", "new_name": given})).unwrap();
        for (folder, name, bus) in [("Return.dup", "Echo", given), ("Return", "Reverb", after)] {
            e.execute("track.rename", &json!({"track": folder, "name": name})).unwrap();
            assert_eq!(folder_bus_name(&e, name), bus);
        }
    }
}

/// `Room BusVerb Bus` begins like `Room Bus`.
#[test]
fn a_bus_that_two_folders_hear_does_not_have_its_name_from_one_that_only_begins_like_it() {
    let mut e = session_with_two_returns();
    for (folder, name) in [("Return", "Room BusVerb"), ("Return.dup", "Room"), ("Room", "Attic")] {
        e.execute("track.rename", &json!({"track": folder, "name": name})).unwrap();
        assert_eq!(folder_bus_name(&e, name), "Room BusVerb Bus");
    }
}

/// Also when only one of them sums on it, whether or not that is the one that the bus has its name from.
#[test]
fn folders_that_hear_one_bus_share_the_new_one_though_only_one_sums_on_it() {
    for feeder in ["T1", "T5"] {
        let mut e = session();
        e.execute("track.input", &json!({"tracks": ["Folder 2"], "input": "Folder 1 Bus"})).unwrap();
        e.execute("track.output", &json!({"tracks": ["T1", "T2"], "output": "main"})).unwrap();
        e.execute("track.output", &json!({"tracks": [feeder], "output": "Folder 1 Bus"})).unwrap();
        e.execute("track.duplicate", &json!({"tracks": ["Folder 2", "Folder 1", "T1", "T5"]})).unwrap();
        assert_ne!(folder_bus(&e, "Folder 1.dup"), folder_bus(&e, "Folder 1"), "{feeder}");
        assert_eq!(folder_bus(&e, "Folder 2.dup"), folder_bus(&e, "Folder 1.dup"), "{feeder}");
        assert_eq!(folder_bus_name(&e, "Folder 1.dup"), "Folder 1.dup Bus", "{feeder}");
    }
}

/// Imports `tracks` into `e` from the session of `donor`.
fn import(e: &mut Engine, donor: &Engine, tracks: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("donor.scraft").to_string_lossy().into_owned();
    soundcraft_engine::io::save_session(&mut Engine::new(donor.session().clone()), &path).unwrap();
    e.execute("file.import_session_data", &json!({"path": path, "tracks": tracks})).unwrap();
}

/// Imports `tracks` into `e` from a session that has the same tracks, as another song made from one template does.
fn import_from_a_twin(e: &mut Engine, tracks: &[&str]) {
    let twin = Engine::new(e.session().clone());
    import(e, &twin, tracks);
}

#[test]
fn an_imported_folder_does_not_play_the_members_of_one_with_its_name() {
    let mut e = session();
    import_from_a_twin(&mut e, &["Folder 1", "T1"]);
    assert_ne!(folder_bus(&e, "Folder 1 1"), folder_bus(&e, "Folder 1"));
    assert_eq!(output(&e, "T1 1"), folder_bus(&e, "Folder 1 1"));
    assert_eq!(output(&e, "T1"), folder_bus(&e, "Folder 1"));
}

/// Also when a track that comes in before it gets the next free name.
#[test]
fn the_bus_of_an_imported_folder_is_named_after_it() {
    let (mut e, mut donor) = (session(), session());
    donor.execute("track.new", &json!({"name": "Folder 1 1"})).unwrap();
    import(&mut e, &donor, &["Folder 1 1", "Folder 1"]);
    assert_eq!(folder_bus_name(&e, "Folder 1 2"), "Folder 1 2 Bus");
}

/// Here, the folder is `Folder 1 1`.
#[test]
fn the_bus_of_an_imported_folder_keeps_a_name_of_its_own() {
    let (mut e, mut donor) = (session(), session());
    donor.execute("setup.io", &json!({"action": "rename_bus", "name": "Folder 1 Bus", "new_name": "Drums"})).unwrap();
    import(&mut e, &donor, &["Folder 1"]);
    assert_eq!(folder_bus_name(&e, "Folder 1 1"), "Drums");
}

/// It finds the folder's bus by its name then, whatever that is.
#[test]
fn a_track_that_is_imported_after_its_folder_still_plays_into_it() {
    for bus in ["Folder 1 Bus", "Folder 1 Bus 2", "Drums"] {
        let (mut e, mut donor) = (Engine::default(), session());
        donor.execute("setup.io", &json!({"action": "rename_bus", "name": "Folder 1 Bus", "new_name": bus})).unwrap();
        import(&mut e, &donor, &["Folder 1"]);
        import(&mut e, &donor, &["T1"]);
        assert_eq!(output(&e, "T1"), folder_bus(&e, "Folder 1"), "{bus}");
    }
}

#[test]
fn a_track_that_is_imported_before_its_folder_plays_into_it() {
    for bus in ["Folder 1 Bus", "Folder 1 Bus 2", "Drums"] {
        let (mut e, mut donor) = (Engine::default(), session());
        donor.execute("setup.io", &json!({"action": "rename_bus", "name": "Folder 1 Bus", "new_name": bus})).unwrap();
        import(&mut e, &donor, &["T1"]);
        import(&mut e, &donor, &["Folder 1"]);
        assert_eq!(output(&e, "T1"), folder_bus(&e, "Folder 1"), "{bus}");
    }
}

#[test]
fn an_imported_folder_hears_a_bus_that_a_local_track_plays_into_even_if_its_width_differs() {
    let mut e = Engine::default();
    e.execute("setup.io", &json!({"action": "create_bus", "name": "FOLDER 1 BUS", "format": "mono"})).unwrap();
    e.execute("track.new", &json!({"name": "Kick"})).unwrap();
    e.execute("track.output", &json!({"tracks": ["Kick"], "output": "FOLDER 1 BUS"})).unwrap();
    let format = e.session().bus_by_name("FOLDER 1 BUS").unwrap().format;
    import(&mut e, &session(), &["Folder 1"]);
    assert_eq!(folder_bus(&e, "Folder 1"), output(&e, "Kick"));
    assert_eq!(e.session().bus_by_name("FOLDER 1 BUS").unwrap().format, format);
}

/// The incoming folder has the same bus id in the donor as the bus here.
#[test]
fn an_imported_folder_does_not_count_itself_as_a_listener() {
    let (mut e, donor) = (session(), session());
    e.execute("track.input", &json!({"tracks": ["Folder 1"], "input": "none"})).unwrap();
    e.execute("track.rename", &json!({"track": "Folder 1", "name": "Old"})).unwrap();
    import(&mut e, &donor, &["Folder 1"]);
    assert_eq!(folder_bus(&e, "Folder 1"), output(&e, "T1"));
}

#[test]
fn an_imported_folder_does_not_share_a_bus_that_another_track_hears() {
    for kind in ["aux", "audio"] {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Return", "kind": kind})).unwrap();
        e.execute("track.input", &json!({"tracks": ["Return"], "input": "FOLDER 1 BUS", "create_bus": true})).unwrap();
        import(&mut e, &session(), &["Folder 1"]);
        assert_ne!(folder_bus(&e, "Folder 1"), input(&e, "Return"), "{kind}");
    }
}

#[test]
fn importing_a_folder_twice_gives_each_copy_its_own_bus() {
    let (mut e, mut donor) = (Engine::default(), session());
    donor.execute("setup.io", &json!({"action": "rename_bus", "name": "Folder 1 Bus", "new_name": "Drums"})).unwrap();
    import(&mut e, &donor, &["Folder 1"]);
    import(&mut e, &donor, &["Folder 1"]);
    assert_ne!(folder_bus(&e, "Folder 1"), folder_bus(&e, "Folder 1 1"));
}

/// Here, `Song Bus` is taken, so the folder's bus is `Song Bus 2`.
#[test]
fn an_imported_track_does_not_play_into_the_new_bus_of_a_folder_that_has_the_name_of_its_own() {
    let (mut e, mut donor) = (session(), session());
    e.execute("track.new", &json!({"name": "SONG", "kind": "folder"})).unwrap();
    donor.execute("track.new", &json!({"name": "Song", "kind": "folder"})).unwrap();
    donor.execute("track.output", &json!({"tracks": ["T3"], "output": "Song Bus 2", "create_bus": true})).unwrap();
    import(&mut e, &donor, &["Song", "T3"]);
    assert_ne!(output(&e, "T3 1"), folder_bus(&e, "Song"));
}

/// The imported `T3` plays into a bus here, so it is no listener on it. That bus is not the folder's either, though a
/// track here plays into it: the donor's `T3` has its name, and nothing tells it from one that an earlier import made.
#[test]
fn an_imported_output_does_not_count_as_a_listener_on_a_local_bus() {
    let (mut e, mut donor) = (session(), session());
    for song in [&mut e, &mut donor] {
        song.execute("track.output", &json!({"tracks": ["T3"], "output": "Folder 1 1 Bus", "create_bus": true})).unwrap();
    }
    import(&mut e, &donor, &["T3", "Folder 1"]);
    assert_ne!(folder_bus(&e, "Folder 1 1"), output(&e, "T3"));
    assert_ne!(folder_bus(&e, "Folder 1 1"), output(&e, "T3 1"));
    assert_eq!(output(&e, "T3 1"), output(&e, "T3"), "the track is still matched by the name of its bus");
}

#[test]
fn a_renamed_folder_does_not_take_another_imported_folders_bus() {
    let (mut e, mut donor) = (session(), session());
    donor.execute("setup.io", &json!({"action": "rename_bus", "name": "Folder 2 Bus", "new_name": "Folder 1 1 Bus"})).unwrap();
    import(&mut e, &donor, &["Folder 1", "Folder 2"]);
    assert_ne!(folder_bus(&e, "Folder 1 1"), folder_bus(&e, "Folder 2 1"));
}

#[test]
fn two_folders_that_hear_one_bus_still_do_after_an_import() {
    let mut e = session();
    e.execute("track.input", &json!({"tracks": ["Folder 2"], "input": "Folder 1 Bus"})).unwrap();
    e.execute("track.output", &json!({"tracks": ["T5"], "output": "Folder 1 Bus"})).unwrap();
    let busses = e.session().busses.len();
    import_from_a_twin(&mut e, &["Folder 1", "T1", "Folder 2", "T5"]);
    assert_eq!(folder_bus(&e, "Folder 1 1"), folder_bus(&e, "Folder 2 1"));
    assert_eq!(e.session().busses.len(), busses + 1, "no bus is left over");
}

/// Whichever of them a copy or an import takes first.
#[test]
fn the_new_bus_of_two_folders_is_named_after_the_one_that_the_old_bus_has_its_name_from() {
    let (mut e, mut donor) = (session(), session_with_a_folder_on_the_bus_of_its_parent());
    e.execute("track.move_to_new_folder", &json!({"tracks": ["T3"], "name": "Outer"})).unwrap();
    import(&mut e, &donor, &["Folder 1", "Outer", "T1"]);
    assert_eq!(folder_bus_name(&e, "Outer 1"), "Outer 1 Bus");
    donor.execute("track.duplicate", &json!({"tracks": ["Folder 1", "Outer", "T1"]})).unwrap();
    assert_eq!(folder_bus_name(&donor, "Outer.dup"), "Outer.dup Bus");
}

/// A track or a VCA Master here has the folder's name, so the folder comes in as `Folder 1 1`.
#[test]
fn an_imported_folder_that_gets_another_name_still_hears_its_tracks() {
    for kind in ["audio", "vca"] {
        for order in [["T1", "Folder 1"], ["Folder 1", "T1"]] {
            let (mut e, donor) = (Engine::default(), session());
            e.execute("track.new", &json!({"name": "Folder 1", "kind": kind})).unwrap();
            for track in order {
                import(&mut e, &donor, &[track]);
            }
            assert_eq!(output(&e, "T1"), folder_bus(&e, "Folder 1 1"), "{kind}, {order:?}");
        }
    }
}

/// Here, the new bus of `Folder 1 1` would be `Folder 1 1 Bus`, which `T3` of the donor plays into.
#[test]
fn the_new_bus_of_an_imported_folder_has_no_name_that_the_donor_uses_for_another() {
    for imports in [&[&["Folder 1", "T3"][..]][..], &[&["Folder 1"], &["T3"]], &[&["T3"], &["Folder 1"]], &[&["T3"], &["Folder 1", "T3"]]] {
        let (mut e, mut donor) = (Engine::default(), session());
        e.execute("track.new", &json!({"name": "Folder 1"})).unwrap();
        e.execute("track.input", &json!({"tracks": ["Folder 1"], "input": "Folder 1 Bus", "create_bus": true})).unwrap();
        donor.execute("track.output", &json!({"tracks": ["T3"], "output": "Folder 1 1 Bus", "create_bus": true})).unwrap();
        for tracks in imports {
            import(&mut e, &donor, tracks);
        }
        assert_ne!(output(&e, "T3"), folder_bus(&e, "Folder 1 1"), "{imports:?}");
    }
}

/// Like an imported Aux Input.
#[test]
fn an_imported_folder_that_only_other_tracks_feed_hears_the_bus_of_that_name() {
    let mut e = session();
    e.execute("track.new", &json!({"name": "Return", "kind": "folder"})).unwrap();
    e.execute("track.output", &json!({"tracks": ["T3"], "output": "Return Bus"})).unwrap();
    import_from_a_twin(&mut e, &["Return"]);
    assert_eq!(folder_bus(&e, "Return 1"), folder_bus(&e, "Return"));
}

/// A donor bus (folder or plain) missing here whose name an output path holds is not created,
/// becomes no route, and is reported in `missing`; a folder's own new bus skips output path names.
#[test]
fn an_imported_bus_never_takes_the_name_of_an_output_path() {
    let import_reply = |e: &mut Engine, donor: &Engine, tracks: &[&str]| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("donor.scraft").to_string_lossy().into_owned();
        soundcraft_engine::io::save_session(&mut Engine::new(donor.session().clone()), &path).unwrap();
        e.execute("file.import_session_data", &json!({"path": path, "tracks": tracks})).unwrap()
    };

    // Folder bus whose name an output path holds here.
    let (mut e, mut donor) = (Engine::default(), session());
    e.execute("setup.io", &json!({"action": "create_output", "name": "Folder 1 Bus", "first_channel": 2})).unwrap();
    donor.execute("mix.send", &json!({"track": "T3", "slot": 0, "bus": "Folder 1 Bus"})).unwrap();
    let reply = import_reply(&mut e, &donor, &["Folder 1", "T1", "T3"]);
    assert!(e.session().bus_by_name("Folder 1 Bus").is_none());
    assert_eq!(input(&e, "Folder 1"), Route::None);
    assert_eq!(output(&e, "T1"), Route::None);
    assert_eq!(send(&e, "T3"), Route::None);
    assert_eq!(
        reply["missing"],
        json!([
            "Folder 1: bus `Folder 1 Bus` has the name of an output path in this session",
            "T1: bus `Folder 1 Bus` has the name of an output path in this session",
            "T3: bus `Folder 1 Bus` has the name of an output path in this session",
        ])
    );

    // Plain bus whose name an output path holds here.
    let (mut e, mut donor) = (Engine::default(), session());
    e.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
    donor.execute("track.output", &json!({"tracks": ["T3"], "output": "Phones", "create_bus": true})).unwrap();
    donor.execute("mix.send", &json!({"track": "T4", "slot": 0, "bus": "Phones"})).unwrap();
    let reply = import_reply(&mut e, &donor, &["T3", "T4"]);
    assert!(e.session().bus_by_name("Phones").is_none());
    assert_eq!(output(&e, "T3"), Route::None);
    assert_eq!(send(&e, "T4"), Route::None);
    assert_eq!(
        reply["missing"],
        json!(
            ["T3: bus `Phones` has the name of an output path in this session", "T4: bus `Phones` has the name of an output path in this session",]
        )
    );

    // A folder's own new bus skips the name of an output path here.
    let (mut e, donor) = (session(), session());
    e.execute("setup.io", &json!({"action": "create_output", "name": "Folder 1 1 Bus", "first_channel": 2})).unwrap();
    let reply = import_reply(&mut e, &donor, &["Folder 1", "T1"]);
    assert_eq!(reply["missing"], json!([]));
    assert!(e.session().bus_by_name("Folder 1 1 Bus").is_none());
    assert_ne!(folder_bus(&e, "Folder 1 1"), folder_bus(&e, "Folder 1"));
    assert_eq!(output(&e, "T1 1"), folder_bus(&e, "Folder 1 1"));
    assert_eq!(folder_bus_name(&e, "Folder 1 1"), "Folder 1 1 Bus 2");
}

#[test]
fn a_drop_lands_before_the_row_it_names_even_when_the_order_is_split() {
    let mut e = session();
    // An order that splits Folder 1 from its members, as a command that inserts a row might leave it.
    let s = e.session_mut();
    let folder = s.tracks.remove(s.tracks.iter().position(|t| t.name == "Folder 1").unwrap());
    let at = s.tracks.iter().position(|t| t.name == "T3").unwrap();
    s.tracks.insert(at, folder);
    drop_before(&mut e, "Folder 1", Some("T4"));
    assert!(before(&e, "T3", "Folder 1") && before(&e, "T2", "T4"), "{:?}", names(&e));
    assert_eq!(parent(&e, "Folder 1"), None);
    assert_eq!(parent(&e, "T4"), None);
    assert_blocks_whole(&e);
}

#[test]
fn a_last_member_dropped_just_below_its_folder_leaves_it() {
    let mut e = session();
    drop_before(&mut e, "T2", Some("T3"));
    assert_eq!(parent(&e, "T2"), None);
    assert_eq!(output(&e, "T2"), Route::Main);
    assert!(before(&e, "T1", "T2") && before(&e, "T2", "T3"), "{:?}", names(&e));

    // A member dropped just below itself but still above a fellow member stays put.
    let doc = e.session_arc();
    let at = index(&e, "T5") + 1;
    if let Some(to) = drop_index(e.session(), &[id(&e, "T5")], at) {
        e.execute("track.move", &json!({"track": "T5", "to": to})).unwrap();
    }
    assert!(Arc::ptr_eq(&doc, &e.session_arc()), "nothing changed: {:?}", names(&e));
}

#[test]
fn a_deep_folder_chain_cannot_be_moved_into_itself() {
    let mut e = Engine::default();
    let depth = 70;
    for i in 0..depth {
        e.execute("track.new", &json!({"kind": "folder", "name": format!("F{i}")})).unwrap();
    }
    let mut nested = e.session().clone();
    for i in 1..depth {
        let (outer, inner) = (nested.tracks[i - 1].id, nested.tracks[i].id);
        nested.track_mut(inner).unwrap().folder = Some(outer);
    }
    e.replace_session(nested);
    assert_eq!(track_block(e.session(), id(&e, "F0")).unwrap().len(), depth, "the outer folder's block holds every level");
    let innermost = format!("F{}", depth - 1);
    assert!(e.execute("track.move", &json!({"track": "F0", "to": 0, "folder": innermost})).is_err());
    assert_eq!(parent(&e, "F0"), None);
}

#[test]
fn several_tracks_move_together_in_order_and_join_the_folder_they_land_in() {
    let mut e = session();
    // T6 picked before T3: the move keeps their order in the list, not the order they were named in.
    let picked = [id(&e, "T6"), id(&e, "T3")];
    let to = drop_index(e.session(), &picked, index(&e, "T2")).unwrap();
    e.execute("track.move", &json!({"tracks": ["T6", "T3"], "to": to})).unwrap();
    assert!(before(&e, "T1", "T3") && before(&e, "T3", "T6") && before(&e, "T6", "T2"), "{:?}", names(&e));
    assert_eq!([parent(&e, "T3"), parent(&e, "T6")], [Some("Folder 1".into()), Some("Folder 1".into())]);
    assert_eq!(output(&e, "T6"), folder_bus(&e, "Folder 1"), "a member re-routes to its new folder");

    // A folder picked with one of its own members carries it; the member keeps its folder.
    let picked = [id(&e, "Folder 2"), id(&e, "T5")];
    let to = drop_index(e.session(), &picked, index(&e, "Folder 1")).unwrap();
    e.execute("track.move", &json!({"tracks": ["Folder 2", "T5"], "to": to})).unwrap();
    assert_eq!(parent(&e, "T5").as_deref(), Some("Folder 2"));
    assert!(before(&e, "Folder 2", "T5") && before(&e, "T5", "Folder 1"), "{:?}", names(&e));
    assert_blocks_whole(&e);
    assert!(e.undo());
    assert_eq!(parent(&e, "T5").as_deref(), Some("Folder 2"));
    assert!(before(&e, "T2", "Folder 2"), "one undo step puts the pair back: {:?}", names(&e));
}

#[test]
fn a_split_selection_dropped_before_its_own_first_track_closes_up() {
    let mut e = Engine::default();
    for name in ["A", "B", "C", "D"] {
        e.execute("track.new", &json!({"name": name})).unwrap();
    }
    let picked = [id(&e, "A"), id(&e, "C")];
    let to = drop_index(e.session(), &picked, index(&e, "A")).expect("the drop changes the order");
    e.execute("track.move", &json!({"tracks": ["A", "C"], "to": to})).unwrap();
    assert_eq!(names(&e), ["A", "C", "B", "D"]);
    // Dropped there again it changes nothing, so there is nothing to send.
    assert_eq!(drop_index(e.session(), &picked, index(&e, "A")), None);
    assert_eq!(drop_index(e.session(), &picked, index(&e, "C")), None);
}

#[test]
fn a_new_folder_made_inside_a_folder_keeps_both_whole() {
    let mut e = session();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["T1"], "name": "Inner"})).unwrap();
    assert_blocks_whole(&e);
    assert_eq!(parent(&e, "T2").as_deref(), Some("Folder 1"));
}

#[test]
fn a_track_moved_from_a_folder_to_a_new_one_plays_through_the_new_one() {
    let mut e = session();
    e.execute("setup.io", &json!({"action": "create_output", "name": "Elsewhere", "first_channel": 2})).unwrap();
    let own = json!({"track": "T2", "output": "Elsewhere"});
    e.execute("track.output", &own).unwrap();
    let elsewhere = output(&e, "T2");
    e.execute("track.move_to_new_folder", &json!({"tracks": ["T1", "T2"], "name": "New"})).unwrap();
    assert_eq!(output(&e, "T1"), folder_bus(&e, "New"));
    assert_eq!(output(&e, "T2"), elsewhere, "an output that was chosen by hand stays");
    // The folder it left can go without taking its sound along.
    e.execute("track.delete", &json!({"tracks": ["Folder 1"]})).unwrap();
    assert_eq!(output(&e, "T1"), folder_bus(&e, "New"));
}

#[test]
fn a_folder_selected_with_its_members_keeps_them_in_a_new_folder() {
    let mut e = session();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["Folder 1", "T1", "T3"], "name": "New"})).unwrap();
    assert_blocks_whole(&e);
    assert_eq!(["T1", "Folder 1", "T3"].map(|t| parent(&e, t).unwrap()), ["Folder 1", "New", "New"]);
    assert_eq!(output(&e, "T1"), folder_bus(&e, "Folder 1"));
}

#[test]
fn a_duplicated_folder_lands_after_all_its_members_even_when_the_order_is_split() {
    let mut e = session();
    // Folder 1, T3, T1, T2: a row that isn't a member sits among Folder 1's members.
    let s = e.session_mut();
    let t3 = s.tracks.remove(s.tracks.iter().position(|t| t.name == "T3").unwrap());
    s.tracks.insert(1, t3);
    e.execute("track.duplicate", &json!({"tracks": ["Folder 1"]})).unwrap();
    assert!(before(&e, "T2", "Folder 1.dup"), "{:?}", names(&e));
}

#[test]
fn tracks_must_be_a_list() {
    let mut e = session();
    e.session_mut().edit.selected_tracks = vec![id(&e, "T4")];
    let doc = e.session_arc();
    assert!(e.execute("track.move", &json!({"tracks": "T3", "to": 0})).is_err());
    assert!(Arc::ptr_eq(&doc, &e.session_arc()), "a refused move changes nothing");
}

#[test]
fn a_track_a_command_adds_among_a_folders_members_keeps_the_folder_whole() {
    let mut e = Engine::default();
    for (name, kind) in [("A", "midi"), ("B", "midi"), ("Y", "audio")] {
        e.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
    }
    e.execute("track.move_to_new_folder", &json!({"tracks": ["A", "B"], "name": "F"})).unwrap();
    // Extract MIDI puts its top-level track just after A, between A and B.
    e.execute("track.extract_midi", &json!({"tracks": ["A"]})).unwrap();
    assert_blocks_whole(&e);
    assert_eq!(parent(&e, "A MIDI"), None);

    // So a drop names the same place in the UI and the engine: A and Y dropped above A close up
    // there, inside F.
    let picked = [id(&e, "A"), id(&e, "Y")];
    let to = drop_index(e.session(), &picked, index(&e, "A")).expect("the drop changes the order");
    e.execute("track.move", &json!({"tracks": ["A", "Y"], "to": to})).unwrap();
    assert!(before(&e, "F", "A") && before(&e, "A", "Y") && before(&e, "Y", "B"), "{:?}", names(&e));
    assert_eq!([parent(&e, "A"), parent(&e, "Y")], [Some("F".into()), Some("F".into())]);
    assert_blocks_whole(&e);
}

#[test]
fn many_tracks_from_different_places_join_a_routing_folder_in_one_move() {
    let mut e = session();
    let loose: Vec<String> = (0..300).map(|i| format!("L{i}")).collect();
    for name in &loose {
        e.execute("track.new", &json!({"name": name})).unwrap();
    }
    e.execute("setup.io", &json!({"action": "create_output", "name": "Out 3-4", "first_channel": 2})).unwrap();
    e.execute("track.output", &json!({"tracks": ["L7"], "output": "Out 3-4"})).unwrap();
    let elsewhere = output(&e, "L7");
    // From the top level and from Folder 2 at once: each leaves its own bus for Folder 1's, wherever it starts.
    let mut picked: Vec<&str> = loose.iter().map(String::as_str).collect();
    picked.extend(["T3", "T6"]);
    e.execute("track.move", &json!({"tracks": picked, "folder": "Folder 1", "to": 0})).unwrap();
    let bus = folder_bus(&e, "Folder 1");
    for name in loose.iter().map(String::as_str).chain(["T3", "T6"]) {
        assert_eq!(parent(&e, name).as_deref(), Some("Folder 1"), "{name} joined the folder");
        if name != "L7" {
            assert_eq!(output(&e, name), bus, "{name} routes to the folder's bus");
        }
    }
    assert_eq!(output(&e, "L7"), elsewhere, "a track routed elsewhere keeps its output");
    assert_eq!(output(&e, "T5"), folder_bus(&e, "Folder 2"), "a track left behind keeps its folder's bus");
    assert_blocks_whole(&e);
}

#[test]
fn a_move_in_a_folder_cycle_never_makes_a_track_its_own_folder_and_reports_where_it_lands() {
    let e = session();
    let mut cyclic = e.session().clone();
    let (f1, f2) = (id(&e, "Folder 1"), id(&e, "Folder 2"));
    cyclic.track_mut(f1).unwrap().folder = Some(f2);
    cyclic.track_mut(f2).unwrap().folder = Some(f1);
    let count = cyclic.tracks.len();
    for track in ["Folder 1", "Folder 2", "T1", "T3"] {
        for to in 0..=count {
            let mut opened = Engine::default();
            opened.replace_session(cyclic.clone());
            let out = opened.execute("track.move", &json!({"track": track, "to": to})).unwrap();
            for t in &opened.session().tracks {
                assert_ne!(t.folder, Some(t.id), "moving {track} to {to} made {} its own folder", t.name);
            }
            if out["moved"] == true {
                assert_eq!(out["index"], index(&opened, track), "moving {track} to {to} reports where it landed");
            }
        }
    }
}

#[test]
fn a_drag_of_a_selected_track_still_moves_when_the_selection_names_a_missing_track() {
    let mut e = session();
    let gone = TrackId(u64::MAX);
    let (t3, t4) = (id(&e, "T3"), id(&e, "T4"));
    e.session_mut().edit.selected_tracks = vec![t4, gone, t3];
    let moving = dragged_tracks(e.session(), t4);
    assert!(!moving.contains(&gone), "a track the session no longer has is left out: {moving:?}");
    assert!(moving.contains(&t3) && moving.contains(&t4), "the rest of the selection still moves: {moving:?}");
    let to = drop_index(e.session(), &moving, index(&e, "Folder 1")).expect("the drop changes the order");
    let ids: Vec<u64> = moving.iter().map(|t| t.0).collect();
    e.execute("track.move", &json!({"tracks": ids, "to": to})).unwrap();
    assert!(before(&e, "T3", "Folder 1") && before(&e, "T4", "Folder 1"), "both selected tracks moved: {:?}", names(&e));
}

/// A sound that is only in the rears stays there, whether the track was in a surround folder or in none.
#[test]
fn a_surround_track_keeps_its_rears_in_a_new_folder() {
    use soundcraft_model::{ChannelFormat, Clip, TrackKind};
    for in_folder in [true, false] {
        let mut e = Engine::default();
        e.execute("setup.main_format", &json!({"format": "5.1"})).unwrap();
        e.execute("track.new", &json!({"kind": "folder", "name": "Effects", "format": "5.1"})).unwrap();
        // A sound that is only in the rears.
        let channels: Vec<Vec<f32>> = (0..6).map(|c| vec![if c > 3 { 0.25 } else { 0.0 }; 4800]).collect();
        let s = e.session_mut();
        let audio = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels };
        let source = soundcraft_engine::io::add_source(s, "wind", audio, None, soundcraft_model::FileFormat::Wav);
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Surround51, Some("Wind"));
        let clip = Clip::audio(s.new_clip_id(), "wind", source, 0, 0, 4800);
        soundcraft_engine::edit::place_clip(s, track, clip);
        if in_folder {
            let folder = id(&e, "Effects");
            e.execute("track.move_to_folder", &json!({"tracks": ["Wind"], "folder": folder.0})).unwrap();
        }
        let levels = |e: &Engine| {
            let out = soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(0, 4800), 512);
            out.iter().map(|ch| (ch[2400] * 100.0).round() / 100.0).collect::<Vec<f32>>()
        };
        let before = levels(&e);
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Wind"], "name": "Weather"})).unwrap();
        assert_eq!(levels(&e), before, "in a folder before: {in_folder}");
    }
}

/// The new folder has one format for all of its tracks: none of them may sound different for that.
#[test]
fn tracks_of_different_formats_sound_the_same_in_a_new_folder() {
    use soundcraft_model::{ChannelFormat, Clip, TrackKind};
    for (format, beside) in [
        (ChannelFormat::Stereo, ChannelFormat::Ambisonics(1)),
        (ChannelFormat::Surround51, ChannelFormat::Ambisonics(3)),
        (ChannelFormat::Surround51, ChannelFormat::Surround60),
    ] {
        let mut e = Engine::default();
        e.execute("setup.main_format", &json!({"format": "5.1"})).unwrap();
        let s = e.session_mut();
        let channels: Vec<Vec<f32>> = (0..format.channels()).map(|c| vec![0.1 * (c + 1) as f32; 4800]).collect();
        let audio = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels };
        let source = soundcraft_engine::io::add_source(s, "wind", audio, None, soundcraft_model::FileFormat::Wav);
        let track = s.add_track(TrackKind::Audio, format, Some("Wind"));
        let clip = Clip::audio(s.new_clip_id(), "wind", source, 0, 0, 4800);
        soundcraft_engine::edit::place_clip(s, track, clip);
        s.add_track(TrackKind::Audio, beside, Some("Beside"));
        let levels = |e: &Engine| {
            let out = soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(0, 4800), 512);
            out.iter().map(|ch| (ch[2400] * 100.0).round() / 100.0).collect::<Vec<f32>>()
        };
        let before = levels(&e);
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Wind", "Beside"]})).unwrap();
        assert_eq!(levels(&e), before, "{format:?} beside {beside:?}");
    }
}

/// A mono or stereo track that is panned to the rears stays there too.
#[test]
fn a_track_panned_to_the_rears_stays_there_in_a_new_folder() {
    use soundcraft_model::{ChannelFormat, Clip, SurroundPan, TrackKind};
    for format in [ChannelFormat::Mono, ChannelFormat::Stereo] {
        let mut e = Engine::default();
        e.execute("setup.main_format", &json!({"format": "5.1"})).unwrap();
        let s = e.session_mut();
        let audio = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; 4800]; format.channels()] };
        let source = soundcraft_engine::io::add_source(s, "wind", audio, None, soundcraft_model::FileFormat::Wav);
        let track = s.add_track(TrackKind::Audio, format, Some("Wind"));
        let clip = Clip::audio(s.new_clip_id(), "wind", source, 0, 0, 4800);
        soundcraft_engine::edit::place_clip(s, track, clip);
        s.track_mut(track).unwrap().mixer.surround = Some(SurroundPan { y: -1.0, ..Default::default() });
        s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Beside"));
        let levels = |e: &Engine| {
            let out = soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(0, 4800), 512);
            out.iter().map(|ch| (ch[2400] * 100.0).round() / 100.0).collect::<Vec<f32>>()
        };
        let before = levels(&e);
        assert!(before[4] > before[0], "the sound is in the rears: {before:?}");
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Wind", "Beside"]})).unwrap();
        assert_eq!(levels(&e), before, "{format:?}");
    }
}
