//! "no input" on an audio track (`Route::None`): the track records and monitors nothing, as
//! Pro Tools' No Input does. New audio tracks get an explicit hardware input instead.
//!
//! Sessions saved before this rule used `Route::None` for an audio track that recorded and
//! monitored hardware input 1 (the selector showed "In 1"). [`upgrade_legacy_inputs`] turns
//! those into the explicit first input when such a session is opened, so it keeps sounding and
//! recording as before. Sessions held by the engine carry [`NO_INPUT_MARKER`], so a "no input"
//! saved by this build stays "no input" when it is opened again.

use std::collections::{HashMap, VecDeque};

use soundcraft_model::{ChannelFormat, Route, Session, TrackKind};

/// Set in `edit.flags` of every session the engine holds: its `Route::None` audio inputs mean
/// "no input". A session without it was saved before that, when they meant hardware input 1.
pub const NO_INPUT_MARKER: &str = "io.none_is_no_input";

/// The input channel an audio track with no input records: no device has it, so the take is
/// digital silence.
pub const NO_INPUT_CHANNEL: usize = usize::MAX;

/// The number of numbered inputs offered while the interface's own number isn't known ([`crate::Engine::device_inputs`]).
pub const NUMBERED_INPUT_COUNT: usize = 8;

/// The path of `width` hardware inputs from channel `first`: `In 3`, or `In 3-4`.
pub(crate) fn input_name(first: usize, width: usize) -> String {
    if width == 1 { format!("In {first}") } else { format!("In {first}-{}", first + width - 1) }
}

/// The first hardware input path of a track of `format`: "In 1", "In 1-2", "In 1-6"…
pub fn first_input(format: ChannelFormat) -> Route {
    Route::Hardware(input_name(1, format.channels().max(1)))
}

/// The zero-based starting channel named by a hardware input route.
pub(crate) fn hardware_input_start(name: &str) -> Option<usize> {
    parse_input_number(name.trim_start_matches("In "))
}

/// The input channels (zero-based) a track `width` channels wide records from `input` on an interface with `available`
/// of them: from the one the route names on. Only a one-channel input goes to every channel of a track that starts at
/// In 1. With no input, [`NO_INPUT_CHANNEL`], which records silence.
pub fn recorded_inputs(input: &Route, width: usize, available: usize) -> Vec<usize> {
    let first = match input {
        Route::None => return vec![NO_INPUT_CHANNEL; width],
        Route::Hardware(name) => recorded_input_start(name),
        _ => 0,
    };
    if available == 1 && first == 0 { vec![0; width] } else { (0..width).map(|k| first.saturating_add(k)).collect() }
}

/// Those of [`recorded_inputs`] the interface doesn't have: a track with any of them can't record.
pub fn missing_inputs(input: &Route, width: usize, available: usize) -> Vec<usize> {
    recorded_inputs(input, width, available).into_iter().filter(|&i| i >= available && i != NO_INPUT_CHANNEL).collect()
}

/// The zero-based input channel recording starts at for the hardware input route `name`: the one
/// it names ([`hardware_input_start`]), else the first.
pub fn recorded_input_start(name: &str) -> usize {
    hardware_input_start(name).unwrap_or(0)
}

fn parse_input_number(input: &str) -> Option<usize> {
    input.split(['-', ' ']).next()?.parse::<usize>().ok().map(|n| n.saturating_sub(1))
}

/// Occupancy also recognizes saved case variants without changing how recording routes them.
fn occupied_input_start(name: &str) -> Option<usize> {
    hardware_input_start(name).or_else(|| {
        let (prefix, number) = name.split_at_checked(3)?;
        prefix.eq_ignore_ascii_case("In ").then_some(number).and_then(parse_input_number)
    })
}

/// The highest channel inputs can start counting up from.
pub(crate) const MAX_HARDWARE_INPUT: usize = 1024;

/// The first channel, from 1, that a hardware input path names: 3 for `In 3` and `In 3-4`. `None`
/// for anything else. It may be above [`MAX_HARDWARE_INPUT`]; the caller refuses that.
pub(crate) fn first_input_channel(name: &str) -> Option<usize> {
    let (prefix, number) = name.trim().split_at_checked(3)?;
    let start = prefix.eq_ignore_ascii_case("In ").then_some(number).and_then(parse_input_number);
    start.map(|start| start.saturating_add(1))
}

/// The numbered hardware inputs a track `width` channels wide takes from the input path `name`: from the one it names on.
pub fn numbered_inputs(name: &str, width: usize) -> std::ops::Range<usize> {
    occupied_input_start(name).map_or(0..0, |start| start.saturating_add(1)..start.saturating_add(1).saturating_add(width))
}

/// Whether an existing route's channel range overlaps an aligned picker path.
fn overlaps_input_path(start: usize, path: usize, width: usize) -> bool {
    let path_start = path.saturating_mul(width);
    start < path_start.saturating_add(width) && path_start < start.saturating_add(width)
}

/// Input assignment shared by all rows of one Track New command.
#[derive(Default)]
pub(crate) struct NewTrackInputs {
    by_width: HashMap<usize, InputPaths>,
}

impl NewTrackInputs {
    /// `available`: the interface's inputs, `None` when not known.
    pub(crate) fn for_row(&mut self, session: &Session, format: ChannelFormat, count: usize, available: Option<usize>) -> Vec<Route> {
        let width = format.channels().max(1);
        let paths = self.by_width.entry(width).or_insert_with(|| InputPaths::new(session, width, available.unwrap_or(NUMBERED_INPUT_COUNT)));
        (0..count).map(|_| Route::Hardware(input_name(paths.next() * width + 1, width))).collect()
    }
}

struct InputPaths {
    count: usize,
    unused: VecDeque<usize>,
    next: usize,
}

impl InputPaths {
    fn new(session: &Session, width: usize, available: usize) -> Self {
        // Wider formats keep the first path.
        let count = (available / width).max(1);
        let mut used = vec![false; count];
        let mut next = 0;
        for track in &session.tracks {
            if track.kind == TrackKind::Audio
                && track.format.channels() == width
                && let Route::Hardware(input) = &track.mixer.input
                && let Some(start) = occupied_input_start(input)
            {
                for (path, occupied) in used.iter_mut().enumerate() {
                    if overlaps_input_path(start, path, width) {
                        *occupied = true;
                        next = (path + 1) % count;
                    }
                }
            }
        }
        let unused: VecDeque<_> = used.iter().enumerate().filter_map(|(index, used)| (!used).then_some(index)).collect();
        if !unused.is_empty() {
            next = 0;
        }
        Self { count, unused, next }
    }

    fn next(&mut self) -> usize {
        if let Some(index) = self.unused.pop_front() {
            return index;
        }
        let index = self.next;
        self.next = (self.next + 1) % self.count;
        index
    }
}

/// Give the new track `id`, if it is an audio track, its first input path (Pro Tools assigns
/// new tracks an input path), and return `id`.
pub(crate) fn assign_first_input(s: &mut Session, id: soundcraft_model::TrackId) -> soundcraft_model::TrackId {
    if let Some(t) = s.track_mut(id)
        && t.kind == TrackKind::Audio
        && t.mixer.input == Route::None
    {
        t.mixer.input = first_input(t.format);
    }
    id
}

/// A session saved before [`NO_INPUT_MARKER`]: each audio track whose input is `Route::None`
/// recorded and monitored hardware input 1, so it gets that input explicitly. Then the session
/// is marked, and running this again changes nothing.
pub fn upgrade_legacy_inputs(s: &mut Session) {
    if s.edit.flag(NO_INPUT_MARKER) {
        return;
    }
    for t in &mut s.tracks {
        if t.kind == TrackKind::Audio && t.mixer.input == Route::None {
            t.mixer.input = first_input(t.format);
        }
    }
    s.edit.set_flag(NO_INPUT_MARKER, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use crate::io::TakePlan;
    use serde_json::json;
    use soundcraft_model::TrackId;

    fn new_track(e: &mut Engine, format: &str) -> TrackId {
        TrackId(e.execute("track.new", &json!({"format": format})).unwrap()["tracks"][0].as_u64().unwrap())
    }

    fn input(e: &Engine, t: TrackId) -> Route {
        e.session().track(t).unwrap().mixer.input.clone()
    }

    #[test]
    fn a_new_audio_track_gets_its_first_input_path() {
        let mut e = Engine::default();
        let mono = new_track(&mut e, "mono");
        let stereo = new_track(&mut e, "stereo");
        assert_eq!(input(&e, mono), Route::Hardware("In 1".into()));
        assert_eq!(input(&e, stereo), Route::Hardware("In 1-2".into()));
        let aux = TrackId(e.execute("track.new", &json!({"kind": "aux"})).unwrap()["tracks"][0].as_u64().unwrap());
        assert_eq!(input(&e, aux), Route::None, "only audio tracks take a hardware input by default");
    }

    #[test]
    fn track_new_assigns_unused_inputs_by_width_across_rows_and_wraps() {
        let mut e = Engine::default();
        let existing = new_track(&mut e, "mono");
        e.execute("track.input", &json!({"tracks": [existing.0], "input": "In 2", "create_bus": false})).unwrap();

        let result = e
            .execute(
                "track.new",
                &json!({"rows": [
                    {"format": "mono", "count": 3},
                    {"format": "stereo", "count": 2},
                    {"format": "mono", "count": 6}
                ]}),
            )
            .unwrap();
        let created = result["tracks"].as_array().unwrap();
        let routes: Vec<_> = created.iter().map(|id| input(&e, TrackId(id.as_u64().unwrap()))).collect();
        let expected = ["In 1", "In 3", "In 4", "In 1-2", "In 3-4", "In 5", "In 6", "In 7", "In 8", "In 1", "In 2"];
        assert_eq!(routes, expected.map(|name| Route::Hardware(name.into())));
        assert_eq!(input(&e, existing), Route::Hardware("In 2".into()));

        let next = new_track(&mut e, "mono");
        assert_eq!(input(&e, next), Route::Hardware("In 3".into()));
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().tracks.len(), 1, "all rows undo together");
        assert_eq!(input(&e, existing), Route::Hardware("In 2".into()));
    }

    /// New tracks take the inputs the interface has, then start again at the first, so each records without its input
    /// being picked by hand: a one-channel microphone on every one of them.
    #[test]
    fn new_tracks_take_only_the_inputs_the_interface_has() {
        for (inputs, format, expected) in [
            (1, "mono", ["In 1", "In 1", "In 1"]),
            (1, "stereo", ["In 1-2", "In 1-2", "In 1-2"]),
            (2, "mono", ["In 1", "In 2", "In 1"]),
            (3, "stereo", ["In 1-2", "In 1-2", "In 1-2"]),
            (18, "stereo", ["In 1-2", "In 3-4", "In 5-6"]),
        ] {
            let mut e = Engine { device_inputs: Some(inputs), ..Engine::default() };
            let made = expected.map(|_| new_track(&mut e, format));
            assert_eq!(made.map(|t| input(&e, t)), expected.map(|name| Route::Hardware(name.into())), "{format} on {inputs}");
            e.execute("mix.record_arm", &json!({"tracks": made.map(|t| t.0), "value": true})).unwrap();
            assert!(crate::io::plan_takes(&e, std::path::Path::new("."), inputs).is_ok(), "{format} on {inputs} records");
        }
    }

    #[test]
    fn track_new_reserves_a_picker_input_for_its_track_width() {
        let mut e = Engine::default();
        let existing = new_track(&mut e, "stereo");
        e.execute("track.input", &json!({"tracks": [existing.0], "input": "In 1", "create_bus": false})).unwrap();
        let mono = new_track(&mut e, "mono");
        let stereo = new_track(&mut e, "stereo");
        assert_eq!(input(&e, existing), Route::Hardware("In 1".into()));
        assert_eq!(input(&e, mono), Route::Hardware("In 1".into()), "a different width has its own paths");
        assert_eq!(input(&e, stereo), Route::Hardware("In 3-4".into()));

        e.execute("mix.record_arm", &json!({"tracks": [existing.0, mono.0, stereo.0], "value": true})).unwrap();
        let plan = crate::io::plan_takes(&e, std::path::Path::new("."), NUMBERED_INPUT_COUNT).unwrap();
        assert_eq!(
            plan.into_iter().map(|(id, inputs, _)| (id, inputs)).collect::<Vec<_>>(),
            vec![(existing, TakePlan::Input(vec![0, 1])), (mono, TakePlan::Input(vec![0])), (stereo, TakePlan::Input(vec![2, 3]))]
        );
    }

    #[test]
    fn track_new_skips_stereo_paths_overlapping_an_existing_route() {
        let mut e = Engine::default();
        let existing = new_track(&mut e, "stereo");
        e.execute("track.input", &json!({"tracks": [existing.0], "input": "In 2", "create_bus": false})).unwrap();
        let next = new_track(&mut e, "stereo");

        assert_eq!(input(&e, existing), Route::Hardware("In 2".into()));
        assert_eq!(input(&e, next), Route::Hardware("In 5-6".into()));

        e.execute("mix.record_arm", &json!({"tracks": [existing.0, next.0], "value": true})).unwrap();
        let plan = crate::io::plan_takes(&e, std::path::Path::new("."), NUMBERED_INPUT_COUNT).unwrap();
        assert_eq!(
            plan.into_iter().map(|(id, inputs, _)| (id, inputs)).collect::<Vec<_>>(),
            vec![(existing, TakePlan::Input(vec![1, 2])), (next, TakePlan::Input(vec![4, 5]))]
        );
    }

    #[test]
    fn an_out_of_catalog_route_does_not_move_the_picker_wrap_cursor() {
        let mut e = Engine::default();
        let routes = ["In 1-2", "In 3-4", "In 5-6", "In 7-8", "In 99"];
        for route in routes {
            let track = new_track(&mut e, "stereo");
            e.execute("track.input", &json!({"tracks": [track.0], "input": route, "create_bus": false})).unwrap();
        }

        let next = new_track(&mut e, "stereo");
        assert_eq!(input(&e, next), Route::Hardware("In 1-2".into()));
    }

    #[test]
    fn track_new_reserves_case_varied_paths_without_redirecting_existing_takes() {
        let mut e = Engine::default();
        let saved_inputs = ["in 1-2", "in 3-4", "iN 5", "In invalid"];
        let mut ids = Vec::new();
        for name in saved_inputs {
            let track = new_track(&mut e, "stereo");
            // As an older session holds them: `track.input` refuses these spellings.
            e.session_mut().track_mut(track).unwrap().mixer.input = Route::Hardware(name.into());
            ids.push(track);
        }
        let no_input = new_track(&mut e, "stereo");
        e.execute("track.input", &json!({"tracks": [no_input.0], "input": "none"})).unwrap();
        let next = new_track(&mut e, "stereo");

        for (id, name) in ids.iter().zip(saved_inputs) {
            assert_eq!(input(&e, *id), Route::Hardware(name.into()));
        }
        assert_eq!(input(&e, no_input), Route::None);
        assert_eq!(input(&e, next), Route::Hardware("In 7-8".into()));

        let track_ids: Vec<_> = ids.iter().copied().chain([no_input, next]).map(|id| id.0).collect();
        e.execute("mix.record_arm", &json!({"tracks": track_ids, "value": true})).unwrap();
        let plan = crate::io::plan_takes(&e, std::path::Path::new("."), NUMBERED_INPUT_COUNT).unwrap();
        let expected: Vec<_> =
            ids.into_iter().map(|id| (id, vec![0, 1])).chain([(no_input, vec![NO_INPUT_CHANNEL; 2]), (next, vec![6, 7])]).collect();
        let expected: Vec<_> = expected.into_iter().map(|(id, inputs)| (id, TakePlan::Input(inputs))).collect();
        assert_eq!(plan.into_iter().map(|(id, inputs, _)| (id, inputs)).collect::<Vec<_>>(), expected);
    }

    #[test]
    fn track_new_wraps_at_the_same_input_across_rows_as_in_one_row() {
        let create = |params: serde_json::Value| {
            let mut e = Engine::default();
            let existing = new_track(&mut e, "mono");
            e.execute("track.input", &json!({"tracks": [existing.0], "input": "In 8", "create_bus": false})).unwrap();
            let result = e.execute("track.new", &params).unwrap();
            let routes: Vec<_> = result["tracks"].as_array().unwrap().iter().map(|id| input(&e, TrackId(id.as_u64().unwrap()))).collect();
            e.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(e.session().tracks.len(), 1);
            assert_eq!(input(&e, existing), Route::Hardware("In 8".into()));
            routes
        };
        let single = create(json!({"format": "mono", "count": 10}));
        let rows = create(json!({"rows": [{"format": "mono", "count": 7}, {"format": "mono", "count": 3}]}));
        let expected = ["In 1", "In 2", "In 3", "In 4", "In 5", "In 6", "In 7", "In 1", "In 2", "In 3"];
        assert_eq!(single, expected.map(|name| Route::Hardware(name.into())));
        assert_eq!(rows, single);
    }

    #[test]
    fn new_audio_tracks_plan_takes_from_successive_mono_inputs_and_stereo_pairs() {
        let mut e = Engine::default();
        let mono = e.execute("track.new", &json!({"format": "mono", "count": 4})).unwrap();
        let stereo = e.execute("track.new", &json!({"format": "stereo", "count": 2})).unwrap();
        let ids: Vec<_> =
            mono["tracks"].as_array().unwrap().iter().chain(stereo["tracks"].as_array().unwrap()).map(|id| id.as_u64().unwrap()).collect();
        e.execute("mix.record_arm", &json!({"tracks": ids, "value": true})).unwrap();
        let plan = crate::io::plan_takes(&e, std::path::Path::new("."), NUMBERED_INPUT_COUNT).unwrap();
        let expected = [vec![0], vec![1], vec![2], vec![3], vec![0, 1], vec![2, 3]].map(TakePlan::Input);
        assert_eq!(plan.into_iter().map(|(id, inputs, _)| (id.0, inputs)).collect::<Vec<_>>(), ids.into_iter().zip(expected).collect::<Vec<_>>());
    }

    #[test]
    fn a_track_with_no_input_records_no_device_channel() {
        let dir = std::env::temp_dir().join(format!("soundcraft-no-input-{}", std::process::id()));
        let mut e = Engine::default();
        let vox = new_track(&mut e, "mono");
        let gtr = new_track(&mut e, "stereo");
        e.execute("track.input", &json!({"tracks": [vox.0, gtr.0], "input": "none"})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [vox.0, gtr.0], "value": true})).unwrap();
        let plan = crate::io::plan_takes(&e, &dir, 30).unwrap();
        assert_eq!(
            plan.iter().map(|(t, inputs, _)| (*t, inputs.clone())).collect::<Vec<_>>(),
            vec![(vox, TakePlan::Input(vec![NO_INPUT_CHANNEL])), (gtr, TakePlan::Input(vec![NO_INPUT_CHANNEL; 2]))]
        );
    }

    #[test]
    fn a_session_saved_before_no_input_existed_keeps_recording_input_1() {
        let mut old = Session::default();
        let vox = old.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
        let gtr = old.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Gtr"));
        let keys = old.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let text = old.to_json().unwrap();
        assert!(!text.contains(NO_INPUT_MARKER));
        let mut e = Engine::default();
        e.replace_session(Session::from_json(&text).unwrap());
        assert_eq!(input(&e, vox), Route::Hardware("In 1".into()));
        assert_eq!(input(&e, gtr), Route::Hardware("In 1-2".into()));
        assert_eq!(input(&e, keys), Route::None, "a MIDI input is left alone");
        assert!(!e.is_dirty(), "opening an old session does not modify it");
    }

    #[test]
    fn no_input_survives_save_and_reopen() {
        let mut e = Engine::default();
        let vox = new_track(&mut e, "mono");
        e.execute("track.input", &json!({"tracks": [vox.0], "input": "no input"})).unwrap();
        let text = e.session().to_json().unwrap();
        let mut reopened = Engine::default();
        reopened.replace_session(Session::from_json(&text).unwrap());
        assert_eq!(input(&reopened, vox), Route::None);
    }

    /// The picker's eight rows are a display limit, not a device limit: a track can record any
    /// input the open interface has.
    #[test]
    fn an_input_above_eight_can_be_chosen_and_records() {
        let mut e = Engine::default();
        let vox = new_track(&mut e, "mono");
        e.execute("track.input", &json!({"tracks": [vox.0], "input": "In 9"})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [vox.0], "value": true})).unwrap();
        // An interface with 18 inputs.
        let plan = crate::io::plan_takes(&e, &std::env::temp_dir(), 18).unwrap();
        assert_eq!(plan[0].1, TakePlan::Input(vec![8]));
    }

    /// A 7.1.4 track's assigned `In 1-12` is itself above the picker rows; once changed it can be
    /// set back to the route the app gave it.
    #[test]
    fn a_tracks_own_first_input_can_be_chosen_again() {
        let mut e = Engine::default();
        let bed = new_track(&mut e, "7.1.4");
        let Route::Hardware(own) = input(&e, bed) else { panic!("no hardware input") };
        e.execute("track.input", &json!({"tracks": [bed.0], "input": "none"})).unwrap();
        e.execute("track.input", &json!({"tracks": [bed.0], "input": own})).unwrap();
        assert_eq!(input(&e, bed), Route::Hardware("In 1-12".into()));
    }
}
