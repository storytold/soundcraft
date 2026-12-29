//! An instrument that loads its sounds through messages to a window of its own, as EZdrummer does on
//! Windows, or through the main thread's queue on macOS, plays in an offline render, from the first note (`harness = false`: plugins only get such
//! messages on the registered UI thread, the process main thread here). No message loop runs, as in
//! `soundcraft-cli`.
#[path = "../../vst3-host/tests/common/fixture.rs"]
mod common;

use soundcraft_mix::render_range;
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, TrackKind};
use soundcraft_time::Range;

fn main() {
    soundcraft_vst3_host::register_ui_thread();
    // nextest lists custom-harness tests with `--list`; each binary here is one test.
    if std::env::args().any(|a| a == "--list") {
        println!("instrument_loads_on_the_main_thread: test");
        return;
    }
    let found = soundcraft_vst3_host::scan_paths(&[common::fixture_dir().to_path_buf()]);
    let kit = found.into_iter().find(|d| d.name == "Fixture Kit Synth").expect("fixture").id;
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let clip = s.new_clip_id();
    let mut notes = soundcraft_midi::Sequence::default();
    notes.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 9600 });
    let track = s.track_mut(t).unwrap();
    track.instrument = Some(Insert::new(kit));
    track.playlist_mut().unwrap().clips.push(Clip::midi(clip, "note", 0, 96_000, notes));
    // The second render makes a new copy of the plugin, while the thread's list of windows is still in use.
    for bounce in ["first", "second"] {
        let out = render_range(&s, Range::new(0, 9600), 512);
        let silent = out[0].iter().filter(|x| x.abs() < 0.1).count();
        assert_eq!(silent, 0, "silent samples of {} in the {bounce} bounce, under a note that starts at 0", out[0].len());
    }
    println!("instrument_loads_on_the_main_thread: ok");
}
