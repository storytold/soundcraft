//! #1990: the commands behind the Groups list's own menu.
use serde_json::json;
use soundcraft_engine::Engine;

fn engine() -> Engine {
    let mut e = Engine::default();
    for name in ["A", "B", "C", "D"] {
        e.execute("track.new", &json!({"name": name})).unwrap();
    }
    e.execute("track.group", &json!({"tracks": ["A", "B"], "name": "First"})).unwrap();
    e.execute("track.group", &json!({"tracks": ["C"], "name": "Second"})).unwrap();
    e
}

fn hidden(e: &Engine) -> Vec<&str> {
    e.session().tracks.iter().filter(|t| t.hidden).map(|t| t.name.as_str()).collect()
}

#[test]
fn delete_active_groups_keeps_the_inactive_ones_and_is_one_undo_step() {
    let mut e = engine();
    e.execute("track.group", &json!({"tracks": ["D"], "name": "Third"})).unwrap();
    e.execute("track.group_toggle", &json!({"group": "Second"})).unwrap();
    let before = e.session().groups.clone();
    let undo_len = e.undo_history().len();
    e.execute("track.groups_delete_active", &json!({})).unwrap();
    assert_eq!(e.session().groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Second"]);
    assert!(e.execute("track.groups_delete_active", &json!({})).is_err(), "nothing is active any more");
    assert_eq!(e.undo_history().len(), undo_len + 1);
    assert!(e.undo());
    assert_eq!(e.session().groups, before);
}

#[test]
fn restore_goes_back_to_the_view_before_the_first_group_command() {
    let mut e = engine();
    e.execute("track.hide", &json!({"tracks": ["D"], "hidden": true})).unwrap();
    assert!(e.execute("track.restore_shown", &json!({})).is_err(), "no group command has run");
    e.execute("track.group_show_only", &json!({"group": "First"})).unwrap();
    e.execute("track.group_show_only", &json!({"group": "Second"})).unwrap();
    assert_eq!(hidden(&e), ["A", "B", "D"]);
    e.execute("track.restore_shown", &json!({})).unwrap();
    assert_eq!(hidden(&e), ["D"], "two views in a row go back to the one before both");
    assert!(e.execute("track.restore_shown", &json!({})).is_err(), "it is used up");
    assert!(e.undo());
    assert_eq!(hidden(&e), ["A", "B", "D"]);
    e.execute("track.restore_shown", &json!({})).unwrap();
    assert_eq!(hidden(&e), ["D"], "undo brings the remembered view back too");
}

#[test]
fn show_all_tracks_starts_afresh() {
    let mut e = engine();
    e.execute("track.group_hide", &json!({"group": "First"})).unwrap();
    e.execute("track.show_all", &json!({})).unwrap();
    assert!(e.execute("track.restore_shown", &json!({})).is_err());
    e.execute("track.hide", &json!({"tracks": ["C"], "hidden": true})).unwrap();
    e.execute("track.group_hide", &json!({"group": "First"})).unwrap();
    e.execute("track.restore_shown", &json!({})).unwrap();
    assert_eq!(hidden(&e), ["C"]);
}

#[test]
fn restore_closes_the_folder_that_show_only_opened() {
    let mut e = engine();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["A", "B"], "name": "F"})).unwrap();
    e.execute("track.folder_toggle", &json!({"track": "F", "open": false})).unwrap();
    let shown = |e: &Engine| e.session().tracks.iter().filter(|t| e.session().track_shown(t)).map(|t| t.name.clone()).collect::<Vec<_>>();
    let before = shown(&e);
    e.execute("track.group_show_only", &json!({"group": "First"})).unwrap();
    assert_eq!(shown(&e), ["A", "B"]);
    e.execute("track.restore_shown", &json!({})).unwrap();
    assert_eq!(shown(&e), before);
}

#[test]
fn undoing_an_edit_leaves_the_groups_on_display_alone() {
    let mut e = engine();
    e.execute("track.group_toggle", &json!({"group": "First"})).unwrap();
    e.execute("view.groups_display", &json!({"show": "mix"})).unwrap();
    assert!(e.undo());
    assert!(e.session().edit.flag("groups_display_mix"));
    e.execute("view.groups_display", &json!({"show": "all"})).unwrap();
    assert!(!e.session().edit.flag("groups_display_mix"));
}

#[test]
fn restore_opens_a_folder_closed_since() {
    let mut e = engine();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["A", "B"], "name": "F"})).unwrap();
    e.execute("track.group_hide", &json!({"group": "First"})).unwrap();
    e.execute("track.folder_toggle", &json!({"track": "F", "open": false})).unwrap();
    e.execute("track.restore_shown", &json!({})).unwrap();
    let shown = |n: &str| e.session().track_shown(e.session().track_by_name(n).unwrap());
    assert!(shown("A") && shown("B"));
}

/// A folder made after the group command was not in the view to go back to: Restore leaves it closed.
#[test]
fn restore_leaves_a_folder_made_since_as_it_is() {
    let mut e = engine();
    e.execute("track.group_hide", &json!({"group": "First"})).unwrap();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["C"], "name": "New"})).unwrap();
    e.execute("track.folder_toggle", &json!({"track": "New", "open": false})).unwrap();
    e.execute("track.restore_shown", &json!({})).unwrap();
    let folder = e.session().track_by_name("New").unwrap();
    assert!(!folder.folder_open);
}

/// A track made after the first group command and hidden by a second one comes back with the rest.
#[test]
fn restore_shows_a_track_made_between_two_group_commands() {
    let mut e = engine();
    e.execute("track.group_hide", &json!({"group": "First"})).unwrap();
    e.execute("track.new", &json!({"name": "Late"})).unwrap();
    let hidden = |e: &Engine| e.session().track_by_name("Late").unwrap().hidden;
    e.execute("track.group_show_only", &json!({"group": "First"})).unwrap();
    assert!(hidden(&e));
    e.execute("track.restore_shown", &json!({})).unwrap();
    assert!(!hidden(&e));
    assert!(e.session().tracks.iter().all(|t| !t.hidden), "and so does everything hidden before");
}
