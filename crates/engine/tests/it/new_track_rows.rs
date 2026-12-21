use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, TrackKind};

/// Mixed rows preserve their order and share one selection and history step.
#[test]
fn mixed_rows_create_in_order_select_every_track_and_undo_in_one_step() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"name": "Existing"})).unwrap();
    let before = e.session().to_json().unwrap();
    let result = e
        .execute(
            "track.new",
            &json!({"rows": [
                {"count": 2, "kind": "audio", "format": "mono", "name": "Dialogue", "timebase": "samples"},
                {"kind": "aux", "format": "stereo", "name": "Reverb", "timebase": "samples"},
                {"kind": "instrument", "format": "stereo", "name": "Keys", "timebase": "ticks", "instrument": "subtractive_synth"},
                {"kind": "folder", "format": "stereo", "name": "Music"}
            ]}),
        )
        .unwrap();
    let s = e.session();
    let created = &s.tracks[1..];
    assert_eq!(created.len(), 5);
    assert_eq!(
        created.iter().map(|t| t.kind).collect::<Vec<_>>(),
        [TrackKind::Audio, TrackKind::Audio, TrackKind::Aux, TrackKind::Instrument, TrackKind::Folder]
    );
    assert_eq!(
        created.iter().map(|t| t.format).collect::<Vec<_>>(),
        [ChannelFormat::Mono, ChannelFormat::Mono, ChannelFormat::Stereo, ChannelFormat::Stereo, ChannelFormat::Stereo]
    );
    assert!(!created[0].ticks_timebase);
    assert!(created[3].ticks_timebase && created[3].instrument.is_some());
    assert_eq!(s.busses.len(), 1);
    let ids = created.iter().map(|t| t.id).collect::<Vec<_>>();
    assert_eq!(s.edit.selected_tracks, ids);
    assert_eq!(result["tracks"], json!(ids));
    let after = s.to_json().unwrap();
    assert!(e.undo());
    assert_eq!(e.session().to_json().unwrap(), before);
    assert!(e.redo());
    assert_eq!(e.session().to_json().unwrap(), after);
}

/// A failure in a later row rolls the complete command back atomically.
#[test]
fn invalid_later_row_leaves_no_partial_creation_or_undo_step() {
    for field in [json!({"kind": "unknown"}), json!({"format": "unknown"})] {
        let mut e = Engine::default();
        let before = e.session().to_json().unwrap();
        assert!(e.execute("track.new", &json!({"rows": [{"kind": "folder"}, field]})).is_err());
        assert_eq!(e.session().to_json().unwrap(), before);
        assert!(!e.can_undo());
        assert!(e.journal.is_empty());
    }
}

/// Row structure and aggregate track count reject malformed or oversized requests.
#[test]
fn row_shape_and_total_size_are_bounded() {
    for rows in [json!(null), json!({}), json!([]), json!([true]), json!([{"rows": []}]), json!([{"count": 128}, {}]), json!(vec![json!({}); 129])] {
        let mut e = Engine::default();
        assert!(e.execute("track.new", &json!({"rows": rows})).is_err(), "{rows}");
        assert!(e.session().tracks.is_empty());
        assert!(!e.can_undo());
    }
    let mut e = Engine::default();
    e.execute("track.new", &json!({"rows": [{"count": 64}, {"count": 64}]})).unwrap();
    assert_eq!(e.session().tracks.len(), 128);
}

/// Calls without `rows` retain the original defaults and per-row count clamp.
#[test]
fn legacy_single_row_parameters_keep_their_defaults_and_count_clamp() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "aux", "count": -1})).unwrap();
    assert_eq!(e.session().tracks.len(), 1);
    assert_eq!(e.session().tracks[0].format, ChannelFormat::Stereo);
    e.execute("track.new", &json!({"count": 200})).unwrap();
    assert_eq!(e.session().tracks.len(), 129);
}

fn names(e: &Engine) -> Vec<&str> {
    e.session().tracks.iter().map(|t| t.name.as_str()).collect()
}

fn add(e: &mut Engine, name: &str) -> soundcraft_model::TrackId {
    let id = e.execute("track.new", &json!({"name": name})).unwrap()["tracks"][0].as_u64().unwrap();
    e.session().tracks.iter().find(|t| t.id.0 == id).unwrap().id
}

/// A new track lands right below the selected track instead of at the end.
#[test]
fn new_track_goes_right_after_the_selected_track() {
    let mut e = Engine::default();
    let a = add(&mut e, "A");
    add(&mut e, "B");
    add(&mut e, "C");
    e.session_mut().edit.selected_tracks = vec![a];
    let created = e.execute("track.new", &json!({"name": "New"})).unwrap();
    assert_eq!(names(&e), ["A", "New", "B", "C"]);
    let new = e.session().tracks[1].id;
    assert_eq!(created["tracks"], json!([new]));
    assert_eq!(e.session().edit.selected_tracks, [new]);
}

/// With several tracks selected the block goes below the lowest one, keeping the row order.
#[test]
fn rows_go_in_order_below_the_lowest_selected_track() {
    let mut e = Engine::default();
    let a = add(&mut e, "A");
    add(&mut e, "B");
    let c = add(&mut e, "C");
    add(&mut e, "D");
    e.session_mut().edit.selected_tracks = vec![c, a];
    e.execute("track.new", &json!({"rows": [{"name": "X"}, {"kind": "aux", "name": "Y"}, {"kind": "folder", "name": "Z"}]})).unwrap();
    assert_eq!(names(&e), ["A", "B", "C", "X", "Y", "Z", "D"]);
}

/// Without a selection new tracks still go to the end, above the master fader.
#[test]
fn without_a_selection_new_tracks_go_to_the_end_above_the_master() {
    let mut e = Engine::default();
    add(&mut e, "A");
    e.execute("track.new", &json!({"kind": "master", "name": "Main"})).unwrap();
    let master = e.session().tracks[1].id;
    add(&mut e, "B");
    e.session_mut().edit.selected_tracks.clear();
    e.execute("track.new", &json!({"name": "New"})).unwrap();
    assert_eq!(names(&e), ["A", "B", "New", "Main"]);
    // A selected master fader stays last too.
    e.session_mut().edit.selected_tracks = vec![master];
    e.execute("track.new", &json!({"name": "Last"})).unwrap();
    assert_eq!(names(&e), ["A", "B", "New", "Last", "Main"]);
}

/// A selected folder keeps its contents together: new tracks go below the whole folder, outside it.
#[test]
fn selected_folder_gets_new_tracks_below_its_contents() {
    let mut e = Engine::default();
    let a = add(&mut e, "A");
    add(&mut e, "B");
    let folder = e.execute("track.move_to_new_folder", &json!({"tracks": [a.0], "name": "F"})).unwrap()["folder"].as_u64().unwrap();
    let folder = e.session().tracks.iter().find(|t| t.id.0 == folder).unwrap().id;
    assert_eq!(names(&e), ["F", "A", "B"]);
    e.session_mut().edit.selected_tracks = vec![folder];
    e.execute("track.new", &json!({"name": "New"})).unwrap();
    assert_eq!(names(&e), ["F", "A", "New", "B"]);
    let new = &e.session().tracks[2];
    assert_eq!(new.folder, None);
    assert_eq!(new.mixer.output, soundcraft_model::Route::Main);
}

/// A track selected inside a folder gets its new neighbours in the same folder, summed through its bus.
#[test]
fn track_selected_inside_a_folder_gets_new_tracks_in_that_folder() {
    let mut e = Engine::default();
    let a = add(&mut e, "A");
    let b = add(&mut e, "B");
    add(&mut e, "C");
    let made = e.execute("track.move_to_new_folder", &json!({"tracks": [a.0, b.0], "name": "F"})).unwrap();
    let folder = e.session().tracks.iter().find(|t| t.id.0 == made["folder"].as_u64().unwrap()).unwrap().id;
    let bus = e.session().track(folder).unwrap().mixer.input.clone();
    e.session_mut().edit.selected_tracks = vec![a];
    e.execute("track.new", &json!({"rows": [{"name": "X"}, {"kind": "folder", "name": "Sub"}]})).unwrap();
    assert_eq!(names(&e), ["F", "A", "X", "Sub", "B", "C"]);
    for t in &e.session().tracks[2..4] {
        assert_eq!(t.folder, Some(folder), "{}", t.name);
        assert_eq!(t.mixer.output, bus, "{}", t.name);
    }
}

/// A master fader moved above the selection does not pull new tracks up: they still go below the selected track.
#[test]
fn a_master_fader_above_the_selection_does_not_move_new_tracks_up() {
    let mut e = Engine::default();
    add(&mut e, "A");
    let b = add(&mut e, "B");
    add(&mut e, "C");
    let master = e.execute("track.new", &json!({"kind": "master", "name": "Main"})).unwrap()["tracks"][0].as_u64().unwrap();
    e.execute("track.move", &json!({"track": master, "to": 0})).unwrap();
    assert_eq!(names(&e), ["Main", "A", "B", "C"]);
    e.session_mut().edit.selected_tracks = vec![b];
    e.execute("track.new", &json!({"name": "New"})).unwrap();
    assert_eq!(names(&e), ["Main", "A", "B", "New", "C"]);
}

/// A selected folder whose members are not contiguous gets new tracks below its last member, not between them.
#[test]
fn new_tracks_go_below_the_last_member_of_a_folder_with_rows_between_its_members() {
    let mut e = Engine::default();
    let a = add(&mut e, "A");
    let b = add(&mut e, "B");
    let c = add(&mut e, "C");
    let made = e.execute("track.move_to_new_folder", &json!({"tracks": [a.0, b.0], "name": "F"})).unwrap();
    let folder = e.session().tracks.iter().find(|t| t.id.0 == made["folder"].as_u64().unwrap()).unwrap().id;
    // An unrelated track sits between the two members.
    let tracks = &mut e.session_mut().tracks;
    let at = tracks.iter().position(|t| t.id == c).unwrap();
    let moved = tracks.remove(at);
    let b_at = tracks.iter().position(|t| t.id == b).unwrap();
    tracks.insert(b_at, moved);
    assert_eq!(names(&e), ["F", "A", "C", "B"]);
    e.session_mut().edit.selected_tracks = vec![folder];
    e.execute("track.new", &json!({"name": "New"})).unwrap();
    assert_eq!(names(&e), ["F", "A", "C", "B", "New"]);
    assert_eq!(e.session().tracks[4].folder, None);
}

/// With several master faders, selecting a later one still puts new tracks above all of them.
#[test]
fn a_selected_later_master_keeps_new_tracks_above_every_master() {
    let mut e = Engine::default();
    add(&mut e, "A");
    e.execute("track.new", &json!({"kind": "master", "name": "M1"})).unwrap();
    let m2 = e.execute("track.new", &json!({"kind": "master", "name": "M2"})).unwrap()["tracks"][0].as_u64().unwrap();
    assert_eq!(names(&e), ["A", "M1", "M2"]);
    let m2 = e.session().tracks.iter().find(|t| t.id.0 == m2).unwrap().id;
    e.session_mut().edit.selected_tracks = vec![m2];
    e.execute("track.new", &json!({"name": "New"})).unwrap();
    assert_eq!(names(&e), ["A", "New", "M1", "M2"]);
}

/// A selected master fader inside a folder takes new tracks above the masters: outside the folder when that is
/// above the folder's row, inside it otherwise.
#[test]
fn a_selected_master_inside_a_folder_never_leaves_new_tracks_above_their_folder() {
    for (masters, order, inside) in [(&["M1", "M2"][..], &["A", "New", "M1", "F", "M2"][..], false), (&["M2"], &["A", "F", "New", "M2"], true)] {
        let mut e = Engine::default();
        add(&mut e, "A");
        for name in masters {
            e.execute("track.new", &json!({"kind": "master", "name": name})).unwrap();
        }
        let master = e.session().track_by_name("M2").unwrap().id;
        e.execute("track.move_to_new_folder", &json!({"tracks": [master.0], "name": "F"})).unwrap();
        let folder = e.session().track_by_name("F").unwrap().id;
        let bus = e.session().track(folder).unwrap().mixer.input.clone();
        e.session_mut().edit.selected_tracks = vec![master];
        e.execute("track.new", &json!({"name": "New"})).unwrap();
        assert_eq!(names(&e), order);
        let new = e.session().track_by_name("New").unwrap();
        let expected = if inside { (Some(folder), bus) } else { (None, soundcraft_model::Route::Main) };
        assert_eq!((new.folder, new.mixer.output.clone()), expected, "{order:?}");
    }
}
