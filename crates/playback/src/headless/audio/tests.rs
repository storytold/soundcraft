#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::super::Devices;
use super::*;
use crate::midi::MidiInputs;
use soundcraft_model::{Clip, Route};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const RATE: u32 = 48_000;
const BLOCK: usize = 480;

/// A saved session with the record-enabled mono audio track `Voice`, in a folder of its own.
struct Setup {
    e: Engine,
    dir: PathBuf,
}

impl Setup {
    fn new(name: &str) -> Setup {
        let dir = std::env::temp_dir().join(format!("soundcraft-headless-audio-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Engine::default();
        run(&mut e, "track.new", json!({"name": "Voice", "kind": "audio", "format": "mono"}));
        run(&mut e, "mix.record_arm", json!({"track": "Voice", "value": true}));
        run(&mut e, "session.save", json!({"path": dir.join("s.scraft").to_str().unwrap()}));
        Setup { e, dir }
    }

    fn clips(&self) -> Vec<Clip> {
        self.e.session().tracks[0].clips().to_vec()
    }

    fn take_files(&self) -> usize {
        std::fs::read_dir(self.dir.join("Audio Files")).map_or(0, |files| files.count())
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn run(e: &mut Engine, id: &str, p: Value) {
    e.execute(id, &p).unwrap();
}

/// Devices on the silent clock, with an input of `channels` that delivers a sine in real time while
/// `plays` is set.
fn devices(channels: usize, plays: &Arc<AtomicBool>) -> Devices {
    let mut d = Devices::with_midi(|off| MidiInputs::with_port_names(off, vec![]));
    d.open_output = |e| Player::on(crate::Tried::NoDevice, &e.session_arc()).started(e.session_arc(), e.state_generations());
    let plays = Arc::clone(plays);
    d.open_input = Box::new(move || {
        let recorder = Recorder::without_device(RATE, channels);
        let (input, plays) = (recorder.test_input(), Arc::clone(&plays));
        std::thread::spawn(move || {
            let began = Instant::now();
            for n in 0..6_000_usize {
                let due = Duration::from_secs_f64((n * BLOCK) as f64 / f64::from(RATE));
                std::thread::sleep(due.saturating_sub(began.elapsed()));
                if !plays.load(Ordering::Relaxed) {
                    break;
                }
                let sine = |i: usize| (i as f32 * 1_000.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.5;
                let block: Vec<f32> = (n * BLOCK..(n + 1) * BLOCK).flat_map(|i| std::iter::repeat_n(sine(i), channels)).collect();
                input.send(&block);
            }
        });
        Ok(recorder)
    });
    d
}

/// Calls `then` on a thread of its own, some time after the take in `dir` started.
fn during_the_take(dir: &Path, then: impl FnOnce() + Send + 'static) {
    let files = dir.join("Audio Files");
    std::thread::spawn(move || {
        while std::fs::read_dir(&files).map_or(0, |files| files.count()) == 0 {
            std::thread::sleep(TICK);
        }
        std::thread::sleep(Duration::from_millis(700));
        then();
    });
}

fn playing() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(true))
}

fn record(d: &mut Devices, e: &mut Engine, p: Value) -> Result<Value, String> {
    d.execute(e, "transport.record", &p).unwrap().map_err(|why| why.to_string())
}

/// The sine is in the take: RMS 0.354 for a peak of 0.5.
fn level(s: &Setup, clip: &Clip) -> f64 {
    let audio = soundcraft_mix::whole(s.e.session().pool.get(clip.source().unwrap()).unwrap()).unwrap();
    let samples = &audio.buffer.channels[0];
    (samples.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / samples.len().max(1) as f64).sqrt()
}

#[test]
fn an_audio_input_is_recorded_without_a_window() {
    let mut s = Setup::new("line");
    let plays = playing();
    run(&mut s.e, "edit.select", json!({"start": 9_600, "end": 9_600}));
    let r = record(&mut devices(1, &plays), &mut s.e, json!({"seconds": 0.5})).unwrap();
    plays.store(false, Ordering::Relaxed);
    let clips = s.clips();
    assert_eq!(clips.iter().map(|c| c.range()).collect::<Vec<_>>(), [Range::new(9_600, 33_600)], "{r}");
    assert_eq!((r["from"].as_i64(), r["to"].as_i64()), (Some(9_600), Some(33_600)));
    // On the silent clock that is the only thing to say.
    assert_eq!(r["problems"].as_array().unwrap().len(), 1, "{r}");
    assert!((level(&s, &clips[0]) - 0.354).abs() < 0.01, "{}", level(&s, &clips[0]));
    s.e.undo();
    assert!(s.clips().is_empty(), "one Undo takes it away");
}

#[test]
fn a_drive_lost_while_the_devices_start_does_not_become_a_local_recording_folder() {
    let mut s = Setup::new("allocated");
    let folder = s.dir.join("Takes");
    let away = s.dir.join("Away");
    std::fs::create_dir(&folder).unwrap();
    let part = folder.join("Voice_01-2.wav");
    std::fs::write(&part, b"earlier part").unwrap();
    run(&mut s.e, "setup.disk_allocation", json!({"path":folder}));
    let plan = io::plan_takes(&s.e, Path::new(""), 1).unwrap();
    assert_eq!(plan[0].2, folder.join("Voice_02.wav"));

    // The input and output start between choosing the names and opening the files.
    std::fs::rename(&folder, &away).unwrap();
    let mut input = Recorder::without_device(RATE, 1);
    let result = arm(&mut s.e, &mut input, plan, false);
    assert!(!folder.exists(), "arming recreated the missing destination");
    assert!(result.is_err());
    assert!(s.clips().is_empty());

    std::fs::rename(&away, &folder).unwrap();
    let plays = playing();
    let result = record(&mut devices(1, &plays), &mut s.e, json!({"seconds": 0.1}));
    plays.store(false, Ordering::Relaxed);
    let reply = result.unwrap();
    assert_eq!(s.clips().len(), 1, "{reply}");
    assert_eq!(s.take_files(), 0);
    assert!(folder.join("Voice_02.wav").is_file());
    assert_eq!(std::fs::read(part).unwrap(), b"earlier part");
}

/// It is over before the input delivers its first block, which is awaited.
#[test]
fn a_take_shorter_than_an_input_block_is_recorded() {
    let mut s = Setup::new("short");
    let plays = playing();
    let r = record(&mut devices(1, &plays), &mut s.e, json!({"seconds": 0.002})).unwrap();
    plays.store(false, Ordering::Relaxed);
    assert_eq!(s.clips()[0].range(), Range::new(0, 96), "{r}");
}

thread_local! {
    /// The devices this test opened, in order.
    static OPENED: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The output may switch the rate of a device that is the input too.
#[test]
fn the_output_is_opened_before_the_input() {
    let mut s = Setup::new("order");
    let plays = playing();
    let mut d = devices(1, &plays);
    d.open_output = |e| {
        OPENED.with_borrow_mut(|o| o.push("output"));
        Player::on(crate::Tried::NoDevice, &e.session_arc()).started(e.session_arc(), e.state_generations())
    };
    let open = d.open_input;
    d.open_input = Box::new(move || {
        OPENED.with_borrow_mut(|o| o.push("input"));
        open()
    });
    record(&mut d, &mut s.e, json!({"seconds": 0.1})).unwrap();
    plays.store(false, Ordering::Relaxed);
    assert_eq!(OPENED.take(), ["output", "input"]);
}

/// A Bluetooth output can take a second to ask for its first block. The take waits for it, and a skip
/// later on is told.
#[test]
fn a_take_waits_for_a_slow_output_and_tells_that_it_skipped() {
    const LATE: Duration = Duration::from_millis(600);
    let mut s = Setup::new("slow");
    let plays = playing();
    let mut d = devices(1, &plays);
    d.open_output = |e| {
        let mut p = Player::on(crate::Tried::NoDevice, &e.session_arc()).started(e.session_arc(), e.state_generations());
        p.silent = false;
        let fault = Arc::clone(&p.fault);
        std::thread::spawn(move || {
            std::thread::sleep(LATE);
            fault.note_callback(Duration::ZERO, BLOCK, f64::from(RATE));
            std::thread::sleep(Duration::from_millis(500));
            fault.note_stream_error(&cpal::Error::new(cpal::ErrorKind::Xrun));
        });
        p
    };
    let (files, began) = (s.dir.join("Audio Files"), Instant::now());
    let early = std::thread::spawn(move || {
        std::thread::sleep(LATE / 2);
        files.exists()
    });
    let r = record(&mut d, &mut s.e, json!({"seconds": 1})).unwrap();
    plays.store(false, Ordering::Relaxed);
    assert!(!early.join().unwrap(), "the take started before the output did");
    assert!(began.elapsed() >= LATE + Duration::from_secs(1), "{:?}", began.elapsed());
    assert_eq!(s.clips()[0].range(), Range::new(0, 48_000), "{r}");
    let problems = r["problems"].as_array().unwrap();
    assert!(problems.len() == 1 && problems[0].as_str().unwrap().contains("output skipped"), "{r}");
}

#[test]
fn a_selection_bounds_the_take() {
    let mut s = Setup::new("selection");
    let plays = playing();
    run(&mut s.e, "edit.select", json!({"start": 4_800, "end": 14_400}));
    let r = record(&mut devices(1, &plays), &mut s.e, json!({"seconds": 60})).unwrap();
    assert_eq!(s.clips()[0].range(), Range::new(4_800, 14_400), "{r}");
    // The next take, shorter than the selection, replaces only what it covers.
    record(&mut devices(1, &plays), &mut s.e, json!({"seconds": 0.1})).unwrap();
    plays.store(false, Ordering::Relaxed);
    assert_eq!(s.clips().iter().map(|c| c.range()).collect::<Vec<_>>(), [Range::new(4_800, 9_600), Range::new(9_600, 14_400)]);
    assert_eq!(s.take_files(), 2);
}

#[test]
fn a_take_stopped_early_keeps_what_was_heard() {
    let mut s = Setup::new("stopped");
    let (plays, stop) = (playing(), StopSwitch::default());
    let press = stop.clone();
    std::thread::spawn(move || {
        while !press.stop() {
            std::thread::sleep(TICK);
        }
    });
    // Pressed before the input even started: nothing was heard, and no file stays behind.
    let r = record(&mut devices(1, &plays).stopped_by(stop.clone()), &mut s.e, json!({"seconds": 60})).unwrap();
    assert!(s.clips().is_empty() && r["problems"].to_string().contains("nothing was recorded"), "{r}");
    assert_eq!(s.take_files(), 0);
    let press = stop.clone();
    during_the_take(&s.dir, move || assert!(press.stop()));
    let r = record(&mut devices(1, &plays).stopped_by(stop), &mut s.e, json!({"seconds": 60})).unwrap();
    plays.store(false, Ordering::Relaxed);
    let range = s.clips()[0].range();
    assert!(range.start == 0 && range.end > 0 && range.end < 60 * 48_000, "{r}");
    assert_eq!(r["to"], json!(range.end));
}

#[test]
fn an_input_that_stops_ends_the_take_and_says_so() {
    let mut s = Setup::new("gone");
    let plays = playing();
    let pull = Arc::clone(&plays);
    during_the_take(&s.dir, move || pull.store(false, Ordering::Relaxed));
    let r = record(&mut devices(1, &plays), &mut s.e, json!({"seconds": 60})).unwrap();
    assert!(r["problems"].to_string().contains("stopped sending audio"), "{r}");
    assert_eq!(s.clips().len(), 1, "what came in is kept: {r}");
}

#[test]
fn what_audio_cannot_do_without_a_window_is_refused() {
    let plays = playing();
    let mut d = devices(1, &plays);
    let mut s = Setup::new("refused");
    let mut refused = |e: &mut Engine, why: &str| {
        let said = record(&mut d, e, json!({"seconds": 1})).unwrap_err();
        assert!(said.contains(why), "{said}");
    };
    run(&mut s.e, "options.pre_post_roll", json!({"value": true}));
    run(&mut s.e, "options.pre_roll", json!({"length": 4_800}));
    refused(&mut s.e, "pre- or post-roll");
    run(&mut s.e, "options.pre_post_roll", json!({"value": false}));
    run(&mut s.e, "options.loop_record", json!({"value": true}));
    run(&mut s.e, "edit.select", json!({"start": 0, "end": 48_000}));
    refused(&mut s.e, "Loop Record");
    run(&mut s.e, "options.loop_record", json!({"value": false}));
    // In 3 on a one-channel input is not recorded from another channel.
    s.e.session_mut().tracks[0].mixer.input = Route::Hardware("In 3".into());
    refused(&mut s.e, "In 3");
    s.e.session_mut().tracks[0].mixer.input = Route::Hardware("In 1".into());
    run(&mut s.e, "track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"}));
    run(&mut s.e, "mix.record_arm", json!({"track": "Keys", "value": true}));
    refused(&mut s.e, "one after the other");
    run(&mut s.e, "mix.record_arm", json!({"track": "Keys", "value": false}));
    s.e.path = None;
    refused(&mut s.e, "save it first");
    d.open_input = Box::new(|| Err("no audio input device".into()));
    s.e.path = Some(s.dir.join("s.scraft").to_string_lossy().into_owned());
    assert!(record(&mut d, &mut s.e, json!({"seconds": 1})).unwrap_err().contains("no audio input device"));
    assert_eq!((s.clips().len(), s.take_files()), (0, 0));
    plays.store(false, Ordering::Relaxed);
}

#[test]
fn a_take_is_placed_by_the_devices_only_when_both_say_their_latency() {
    let at = Instant::now();
    let moment = |ms: u64| Moment { at: at + Duration::from_millis(ms), clock: None };
    let ms = |ms| Some(Duration::from_millis(ms));
    let rate = f64::from(RATE);
    assert_eq!(placement(Some((moment(30), ms(10))), Some(moment(10)), ms(5), 7, rate), 960);
    assert_eq!(placement(Some((moment(10), ms(10))), Some(moment(30)), ms(5), 7, rate), -960);
    assert_eq!(placement(Some((moment(30), None)), Some(moment(10)), ms(5), 7, rate), 7);
    assert_eq!(placement(Some((moment(30), ms(10))), Some(moment(10)), None, 7, rate), 7);
    assert_eq!(placement(Some((moment(30), ms(10))), None, ms(5), 7, rate), 7);
    assert_eq!(placement(Some((moment(1_500), ms(10))), Some(moment(10)), ms(5), 7, rate), 7);
    assert_eq!(placement(Some((moment(30), ms(900))), Some(moment(10)), ms(200), 7, rate), 7);
}

/// An agent's folders hold for the thread that runs its command, and a take is written on another one.
#[cfg(unix)]
#[test]
fn a_take_stays_inside_the_folders_an_agent_was_given() {
    use soundcraft_engine::file_access::{AutomationRoots, confine};
    let mut s = Setup::new("roots");
    let plays = playing();
    let mut d = devices(1, &plays);
    let (outside, folder) = (s.dir.join("outside"), s.dir.join("given"));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    run(&mut s.e, "session.save_as", json!({"path": folder.join("s.scraft").to_str().unwrap()}));
    let mut within = |read: &[&Path], s: &mut Setup| {
        let roots = AutomationRoots::new(read, &[&folder]).unwrap();
        confine(roots.as_ref(), || record(&mut d, &mut s.e, json!({"seconds": 0.1})))
    };
    let taken = |dir: &Path| std::fs::read_dir(dir).map_or(0, |files| files.count());
    let files = folder.join("Audio Files");
    let _ = std::fs::remove_dir_all(&files);

    let why = within(&[], &mut s).unwrap_err();
    assert!(why.contains("read"), "it could not be read back: {why}");
    assert_eq!(taken(&files), 0);

    std::os::unix::fs::symlink(&outside, &files).unwrap();
    within(&[&folder], &mut s).unwrap_err();
    assert_eq!(taken(&outside), 0, "the folder's link leads out of the roots");
    std::fs::remove_file(&files).unwrap();

    let r = within(&[&folder], &mut s).unwrap();
    plays.store(false, Ordering::Relaxed);
    assert_eq!((s.clips().len(), taken(&files)), (1, 1), "{r}");
}
