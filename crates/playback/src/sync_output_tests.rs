use super::*;
use crate::beat_clock::Cursor;
use crate::sync_clock::{DeviceTiming, Presentation};
use craft_midi::sync::{CLOCK, CONTINUE, START, STOP};
use std::sync::atomic::{AtomicBool, AtomicUsize};

#[derive(Default)]
struct FakePort {
    messages: Vec<(Instant, Vec<u8>)>,
}
impl SyncPort for FakePort {
    fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
        self.messages.push((at, bytes.to_vec()));
        Ok(at)
    }
}
fn block(start: Instant, sample: f64, frames: f64, lead: Duration) -> Presentation {
    Presentation {
        generation: 0,
        sample_rate: soundcraft_time::SampleRate::default(),
        system_delay_samples: 0,
        pass: 1,
        origin: 0,
        playing: true,
        sample,
        limit: sample + frames,
        heard_at: start + lead,
        samples_per_second: 48_000.,
        looped: None,
        end: None,
        lead: Some(lead),
    }
}

/// Samples between two [`Pulse`] messages.
const PULSE: i64 = 480;

/// A stand-in protocol for the worker tests: from the start of each playing pass, one
/// controller message per [`PULSE`] presentation samples, stamped with that sample's deadline.
#[derive(Default)]
struct Pulse {
    pass: Option<u64>,
    next: i64,
}
const fn tick(n: i64) -> [u8; 3] {
    [0xb0, 1, (n % 128) as u8]
}
impl Pulse {
    fn boxed(_: &str) -> Box<dyn SyncEncoder> {
        Box::<Pulse>::default()
    }
}
impl SyncEncoder for Pulse {
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn update(&mut self, b: Presentation, now: Instant, _: &Session, send: &mut dyn FnMut(Instant, &[u8])) -> Option<Instant> {
        if !b.playing {
            self.pass = None;
            return None;
        }
        if self.pass != Some(b.pass) {
            self.pass = Some(b.pass);
            self.next = b.origin;
        }
        let at = b.sample_index_at(now);
        while self.next <= at {
            send(b.instant_for(self.next as f64).min(now), &tick(self.next / PULSE));
            self.next += PULSE;
        }
        Some(b.instant_for(self.next as f64).max(now))
    }
}
fn active_port(offset: i64, compensate: bool) -> Port<FakePort> {
    Port {
        link: Some(FakePort::default()),
        retry: Instant::now(),
        routes: [Some(Route { map: None, offset, compensate, encoder: Box::<Pulse>::default(), ran_out: None }), None, None],
        failure: None,
        future: Vec::new(),
        stop_pending: false,
        timing_epochs: [0; ROUTE_KINDS],
        waiting_for_timing: false,
        opened: true,
    }
}
fn routes(ports: &[(&str, i64)], compensate: bool) -> Update {
    Update::Routes(RouteKind::Notes, ports.iter().map(|(n, o)| (n.to_string(), *o)).collect(), compensate, Pulse::boxed)
}

#[test]
fn output_stream_lead_survives_bad_callbacks_and_updates_on_recovery() {
    let mut stream = crate::sync_clock::StreamLead::default();
    let base = Instant::now();
    for (report, expected) in [(Some(15), 15), (None, 15), (Some(1_001), 15), (Some(9), 9), (Some(0), 0), (None, 0)] {
        let t = stream.observe(base, report.map(Duration::from_millis));
        assert_eq!(t.heard_instant(48_000., 48), base + Duration::from_millis(expected + 1));
    }
}

#[test]
fn timing_warning_follows_the_compensated_destinations() {
    let mut out = Output::default();
    let mut publisher = Publisher::new(out.view.clone(), out.metrics.clone());
    publisher.observe(crate::sync_clock::StreamLead::default().observe(Instant::now(), None), 0.01);
    let unknown = Some(crate::OutputTimingIssue::Unknown);
    out.routes[0].compensate = true;
    assert_eq!(out.timing_issue(), None, "no destinations require output timing");
    out.routes[0].ports.push(("DIN".into(), 0));
    assert_eq!(out.timing_issue(), unknown);
    out.routes[0].compensate = false;
    assert_eq!(out.timing_issue(), None, "an uncompensated route uses no device lead");
}

#[test]
fn timing_is_unknown_only_until_the_device_first_reports_it() {
    let out = Output::default();
    let mut publisher = Publisher::new(out.view.clone(), out.metrics.clone());
    let mut stream = crate::sync_clock::StreamLead::default();
    let base = Instant::now();
    assert!(!out.timing_unknown(), "no callback yet");
    publisher.observe(stream.observe(base, None), 0.01);
    assert!(out.timing_unknown(), "known without any compensated route: the UI then sends uncompensated");
    publisher.observe(stream.observe(base, Some(Duration::from_millis(5))), 0.01);
    assert!(!out.timing_unknown());
    publisher.observe(stream.observe(base, None), 0.01);
    assert!(!out.timing_unknown(), "a device that stops reporting keeps its last lead");
}

#[test]
fn output_stream_lead_is_unknown_for_a_new_output_until_the_first_valid_report() {
    let mut out = Output::default();
    out.routes[0] = Routes { ports: vec![("DIN".into(), 0)], compensate: true };
    let mut publisher = Publisher::new(out.view.clone(), out.metrics.clone());
    let mut old = crate::sync_clock::StreamLead::default();
    let base = Instant::now();
    assert_eq!(out.status().lead_source, crate::OutputLeadSource::Unobserved);
    assert_eq!(out.timing_issue(), None);
    publisher.observe(old.observe(base, Some(Duration::from_millis(15))), 0.01);
    publisher.observe(old.observe(base, Some(Duration::from_secs(2))), 0.01);
    assert_eq!(out.timing_issue(), Some(crate::OutputTimingIssue::Retained { lead_us: 15_000 }));
    assert_eq!(out.status().ports["DIN"].notes_total_us, Some(15_000));
    let mut reopened = crate::sync_clock::StreamLead::default();
    publisher.observe(reopened.observe(base, None), 0.01);
    let status = serde_json::to_value(out.status()).unwrap();
    assert_eq!(status["reported_lead_us"], serde_json::Value::Null);
    assert_eq!(status["ports"]["DIN"]["notes_total_us"], serde_json::Value::Null);
    assert_eq!(status["ports"]["DIN"]["lead_source"], "unknown");
    assert_eq!(status["ports"]["DIN"]["notes_enabled"], true);
    assert_eq!(out.timing_issue(), Some(crate::OutputTimingIssue::Unknown));
    publisher.observe(reopened.observe(base, Some(Duration::ZERO)), 0.01);
    assert_eq!(out.timing_issue(), None);
    assert_eq!(out.status().ports["DIN"].notes_total_us, Some(0));
    assert_eq!(out.status().lead_source, crate::OutputLeadSource::Reported);
    publisher.observe(reopened.observe(base, None), 0.01);
    assert_eq!(out.timing_issue(), Some(crate::OutputTimingIssue::Retained { lead_us: 0 }));
    assert_eq!(out.status().ports["DIN"].lead_source, crate::OutputLeadSource::Retained);
}

#[test]
fn output_stream_lead_wakes_a_parked_worker_after_the_first_valid_report() {
    struct Wire(Sender<Vec<u8>>);
    impl SyncPort for Wire {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            self.0.send(bytes.to_vec()).unwrap();
            Ok(at)
        }
    }
    let view = View::default();
    view.lock().unwrap().push(Presentation { lead: None, ..block(Instant::now(), 0., 48_000., Duration::ZERO) });
    let worker_view = view.clone();
    let (tx, rx) = channel();
    let (wire, packets) = channel();
    let (opened, ready) = channel();
    let worker = std::thread::spawn(move || {
        drive(worker_view, Arc::new(Session::default()), rx, Default::default(), Arc::default(), |_| {
            opened.send(()).unwrap();
            Ok((Wire(wire.clone()), None))
        })
    });
    tx.send(routes(&[("DIN", 0)], true)).unwrap();
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    // Longer than the normal control-change wake window; recovery must not
    // need another transport command or an idle polling loop.
    assert!(matches!(packets.recv_timeout(Duration::from_millis(400)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)));
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000., Duration::from_millis(15)));
    assert_eq!(packets.recv_timeout(Duration::from_secs(2)).unwrap(), tick(0));
    drop(tx);
    worker.thread().unpark();
    worker.join().unwrap();
}

#[test]
fn output_stream_lead_gates_only_compensated_midi_until_a_timestamp_is_available() {
    let base = Instant::now();
    let view = View::default();
    let session = Session::default();
    let stats = Stats::default();
    let mut compensated = active_port(0, true);
    let mut direct = active_port(0, false);
    let mut stream = crate::sync_clock::StreamLead::default();
    let publish = |timing: DeviceTiming, sample: f64| {
        view.lock().unwrap().push(Presentation {
            lead: timing.lead(),
            heard_at: timing.heard_instant(48_000., 0),
            ..block(timing.callback, sample, 48_000., Duration::ZERO)
        });
    };
    publish(stream.observe(base, None), 0.);
    compensated.poll("comp", base, &session, &view, &stats, &mut vec![]);
    direct.poll("direct", base, &session, &view, &stats, &mut vec![]);
    assert!(compensated.link.as_ref().unwrap().messages.is_empty());
    assert_eq!(direct.link.as_ref().unwrap().messages, [(base, tick(0).to_vec())]);
    let next = base + Duration::from_millis(10);
    let lead = Duration::from_millis(15);
    publish(stream.observe(next, Some(lead)), 0.);
    let due = next + lead;
    assert_eq!(compensated.poll("comp", next, &session, &view, &stats, &mut vec![]), Some(due));
    assert!(compensated.link.as_ref().unwrap().messages.is_empty());
    compensated.poll("comp", due, &session, &view, &stats, &mut vec![]);
    assert_eq!(compensated.link.as_ref().unwrap().messages, [(due, tick(0).to_vec())]);
}

#[test]
fn destination_stamp_includes_device_lead_and_signed_port_offset_once() {
    let base = Instant::now();
    let lead = Duration::from_millis(30);
    let view = View::default();
    view.lock().unwrap().push(block(base, 0., 4096., lead));
    let session = Session::default();
    for (offset, compensate, expected) in [(0, true, 30), (0, false, 0), (-240, true, 25), (240, true, 35)] {
        let mut port = active_port(offset, compensate);
        let due = base + Duration::from_millis(expected);
        for now in [due - Duration::from_micros(1), due] {
            port.poll("virtual", now, &session, &view, &Stats::default(), &mut Vec::new());
        }
        assert_eq!(port.link.unwrap().messages, [(due, tick(0).to_vec())]);
    }
}

#[test]
fn fractional_limits_never_overshoot_the_next_buffer_and_a_stall_is_capped() {
    let now = Instant::now();
    for (ratio, size) in [(44_100. / 48_000., 64), (48_000. / 44_100., 1024), (0.5, 65), (1.025, 256)] {
        let dur = Duration::from_secs_f64(size as f64 / 48_000.);
        let mut previous = 0;
        for i in 0..100 {
            let sample = i as f64 * size as f64 * ratio;
            let b = Presentation { samples_per_second: 48_000. * ratio, ..block(now + dur * i, sample, size as f64 * ratio, Duration::ZERO) };
            assert!(b.sample_index_at(b.heard_at) >= previous);
            previous = b.sample_index_at(now + Duration::from_secs(10));
        }
    }
}
#[test]
fn reported_lead_is_bounded_and_shared_chunk_offsets_are_monotonic() {
    let now = Instant::now();
    let lead = Duration::from_millis(30);
    assert!(DeviceTiming::new(now, None, 0).clamped);
    assert_eq!(DeviceTiming::new(now, Some(Duration::from_secs(2)), 0).lead(), None);
    let a = DeviceTiming::new(now, Some(lead), 0);
    let b = DeviceTiming::new(now, Some(lead), 8192);
    assert_eq!(a.heard_instant(48_000., 8192), b.heard_instant(48_000., 0));
}

#[test]
fn send_errors_trigger_one_reconnect_and_reset_the_encoder() {
    struct Sink {
        fail: bool,
        events: Sender<Vec<u8>>,
    }
    impl SyncPort for Sink {
        fn send_at(&mut self, _at: Instant, b: &[u8]) -> Result<Instant, String> {
            if self.fail {
                return Err("device disappeared".into());
            }
            self.events.send(b.to_vec()).unwrap();
            Ok(Instant::now())
        }
    }
    let now = Instant::now();
    let view = View::default();
    view.lock().unwrap().push(block(now, 0., 48_000., Duration::ZERO));
    let (tx, rx) = channel();
    let (evt, got) = channel();
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let trouble = Arc::new(Mutex::new(None));
    let status = trouble.clone();
    let stats = Arc::new(Stats::default());
    let metrics = stats.clone();
    let handle = std::thread::spawn(move || {
        drive(view, Arc::new(Session::default()), rx, status, metrics, move |_| {
            let attempt = count.fetch_add(1, Relaxed);
            Ok((Sink { fail: attempt == 0, events: evt.clone() }, None))
        })
    });
    tx.send(routes(&[("DIN", 0)], true)).unwrap();
    // The error is published by the worker thread, which a loaded machine may schedule late.
    let deadline = Instant::now() + Duration::from_secs(4);
    while trouble.lock().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(trouble.lock().unwrap().as_deref(), Some("DIN: device disappeared"));
    assert!(!stats.connected().contains("DIN"));
    // The reopened port's reset encoder starts the pass again.
    assert_eq!(got.recv_timeout(Duration::from_secs(4)).unwrap(), tick(0));
    assert!(stats.connected().contains("DIN"));
    assert_eq!(attempts.load(Relaxed), 2, "one failed connection and one replacement");
    drop(tx);
    handle.join().unwrap();
}

#[test]
fn a_port_that_leaves_the_list_is_named_unavailable_and_reopened_with_a_reset_when_listed_again() {
    struct Link(Sender<Vec<u8>>);
    impl SyncPort for Link {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            // Like CoreMIDI for a removed destination: sending never fails.
            let _ = self.0.send(bytes.to_vec());
            Ok(at)
        }
    }
    /// A port list that the test changes, as a device is unplugged and plugged back in.
    struct Registry {
        listed: Arc<Mutex<BTreeSet<String>>>,
        opens: Arc<AtomicUsize>,
        wire: Sender<Vec<u8>>,
    }
    impl ports::Connect<Link> for Registry {
        fn open(&mut self, label: &str) -> Option<Result<(Link, Option<String>), String>> {
            if !self.listed.lock().unwrap().contains(label) {
                return Some(Err(format!("MIDI output {label} unavailable")));
            }
            self.opens.fetch_add(1, Relaxed);
            Some(Ok((Link(self.wire.clone()), None)))
        }
        fn lists(&self) -> bool {
            true
        }
        fn listed(&mut self, labels: &BTreeSet<String>) -> Option<BTreeSet<String>> {
            Some(self.listed.lock().unwrap().intersection(labels).cloned().collect())
        }
    }
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let (wire, got) = channel();
    let listed = Arc::new(Mutex::new(BTreeSet::from(["DIN".to_string()])));
    let opens = Arc::new(AtomicUsize::new(0));
    let registry = Registry { listed: listed.clone(), opens: opens.clone(), wire };
    let trouble = Arc::new(Mutex::new(None));
    let stats = Arc::new(Stats::default());
    let handle = {
        let (trouble, stats) = (trouble.clone(), stats.clone());
        std::thread::spawn(move || drive_ports(view, Arc::new(Session::default()), rx, trouble, stats, registry))
    };
    let wait_for = |what: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !what() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        what()
    };
    tx.send(routes(&[("DIN", 0)], false)).unwrap();
    assert_eq!(got.recv_timeout(Duration::from_secs(3)).unwrap(), tick(0));
    assert!(stats.connected().contains("DIN"));
    // Unplugged: within a tick of the list it is reported and no longer counted as connected.
    listed.lock().unwrap().clear();
    assert!(wait_for(&|| trouble.lock().unwrap().as_deref() == Some("MIDI output DIN unavailable")));
    assert!(!stats.connected().contains("DIN"));
    while got.try_recv().is_ok() {}
    std::thread::sleep(Duration::from_millis(50));
    assert!(got.try_recv().is_err(), "nothing is sent to a port that is gone");
    // Plugged back in: reopened, the encoder reset (it starts the pass again), the error gone.
    listed.lock().unwrap().insert("DIN".into());
    assert_eq!(got.recv_timeout(Duration::from_secs(3)).unwrap(), tick(0));
    assert!(wait_for(&|| trouble.lock().unwrap().is_none()));
    assert!(stats.connected().contains("DIN"));
    assert_eq!(opens.load(Relaxed), 2);
    drop(tx);
    handle.thread().unpark();
    handle.join().unwrap();
}

/// One cable carries the audio and the MIDI, and is pulled during a long note: the releases sent
/// when the audio runs out go nowhere. Plugged back in while no block has come since, the port
/// is quieted on its new connection all the same.
#[test]
fn a_port_reopened_after_the_audio_ran_out_is_quieted_without_a_new_block() {
    use soundcraft_model::{ChannelFormat, Clip, MidiOutput, TrackKind};
    /// Each message sent, and whether it arrived.
    struct Link {
        deaf: Arc<AtomicBool>,
        wire: Sender<(bool, Vec<u8>)>,
    }
    impl SyncPort for Link {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            // Like CoreMIDI for a removed destination: sending never fails.
            let _ = self.wire.send((!self.deaf.load(Relaxed), bytes.to_vec()));
            Ok(at)
        }
    }
    struct Cable {
        listed: Arc<AtomicBool>,
        deaf: Arc<AtomicBool>,
        wire: Sender<(bool, Vec<u8>)>,
    }
    impl ports::Connect<Link> for Cable {
        fn open(&mut self, label: &str) -> Option<Result<(Link, Option<String>), String>> {
            if !self.listed.load(Relaxed) {
                return Some(Err(format!("MIDI output {label} unavailable")));
            }
            Some(Ok((Link { deaf: self.deaf.clone(), wire: self.wire.clone() }, None)))
        }
        fn lists(&self) -> bool {
            true
        }
        fn listed(&mut self, labels: &BTreeSet<String>) -> Option<BTreeSet<String>> {
            Some(if self.listed.load(Relaxed) { labels.clone() } else { BTreeSet::new() })
        }
    }
    let mut s = Session::new("t", soundcraft_time::SampleRate::HZ_48000);
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480_000 };
    let seq = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "m", 0, 480_000, seq));
    MidiOutput::store(&mut s.edit, t, Some(MidiOutput { device: "DIN", channel: 0 }));
    let view = View::default();
    let ((tx, rx), (wire, got)) = (channel(), channel());
    let (listed, deaf) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
    let cable = Cable { listed: listed.clone(), deaf: deaf.clone(), wire };
    let stats = Arc::new(Stats::default());
    let handle = {
        let (view, stats) = (view.clone(), stats.clone());
        std::thread::spawn(move || drive_ports(view, Arc::new(s), rx, Arc::default(), stats, cable))
    };
    tx.send(Update::Routes(RouteKind::Notes, vec![("DIN".into(), 0)], false, crate::track_midi::TrackMidi::boxed)).unwrap();
    // The only block: the note starts in it, and no other block follows.
    view.lock().unwrap().push(block(Instant::now(), 0., 480., Duration::ZERO));
    let wait = Duration::from_secs(4);
    let expect = |arrived: bool, message: [u8; 3]| while got.recv_timeout(wait).expect("a message") != (arrived, message.to_vec()) {};
    expect(true, [0x90, 60, 100]);
    // The cable is out, the port not yet missed: it takes the releases of the run-out audio.
    deaf.store(true, Relaxed);
    expect(false, [0xbf, 120, 0]);
    listed.store(false, Relaxed);
    let deadline = Instant::now() + wait;
    while stats.connected().contains("DIN") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!stats.connected().contains("DIN"));
    deaf.store(false, Relaxed);
    listed.store(true, Relaxed);
    expect(true, [0xb0, 64, 0]);
    expect(true, [0xb0, 123, 0]);
    drop(tx);
    handle.thread().unpark();
    handle.join().unwrap();
}

/// Opening a port can keep the MIDI system busy for a while (a device still starting up). The
/// worker that times every port hands the opening to another thread and keeps sending to the
/// ports already open.
#[test]
fn a_port_that_is_slow_to_open_does_not_hold_up_the_open_ones() {
    struct Link(String, Sender<(String, Vec<u8>)>);
    impl SyncPort for Link {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            let _ = self.1.send((self.0.clone(), bytes.to_vec()));
            Ok(at)
        }
    }
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let (wire, got) = channel();
    let (release, gate) = channel::<()>();
    let gate = Mutex::new(gate);
    let opener = ports::Opener::new(move |label: &str| {
        if label == "A slow" {
            let _ = gate.lock().unwrap().recv();
        }
        Ok((Link(label.to_owned(), wire.clone()), None))
    });
    let handle = std::thread::spawn(move || drive_ports(view, Arc::new(Session::default()), rx, Arc::default(), Arc::default(), opener));
    tx.send(routes(&[("A slow", 0), ("B", 0)], false)).unwrap();
    let first = got.recv_timeout(Duration::from_secs(3));
    assert_eq!(first.ok(), Some(("B".to_owned(), tick(0).to_vec())), "the open port plays while the other one is still opening");
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut slow_played = false;
    while !slow_played && Instant::now() < deadline {
        slow_played = got.recv_timeout(Duration::from_millis(100)).is_ok_and(|(port, _)| port == "A slow");
    }
    assert!(slow_played, "and the slow port plays once it is open");
    drop(tx);
    handle.thread().unpark();
    handle.join().unwrap();
}

#[test]
fn every_unavailable_output_is_named_in_the_status_error() {
    let now = Instant::now();
    let view = View::default();
    view.lock().unwrap().push(block(now, 0., 0., Duration::ZERO));
    let (tx, rx) = channel();
    let trouble = Arc::new(Mutex::new(None));
    let status = trouble.clone();
    let handle = std::thread::spawn(move || {
        drive(view, Arc::new(Session::default()), rx, status, Arc::default(), |name| {
            if name == "Open" { Ok((FakePort::default(), None)) } else { Err(format!("MIDI output {name} unavailable")) }
        })
    });
    tx.send(routes(&[("Gone A", 0), ("Open", 0), ("Gone B", 0)], true)).unwrap();
    let expected = "MIDI output Gone A unavailable; MIDI output Gone B unavailable";
    let deadline = Instant::now() + Duration::from_secs(2);
    while trouble.lock().unwrap().as_deref() != Some(expected) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(trouble.lock().unwrap().as_deref(), Some(expected));
    // Clearing one destination leaves only the other one in the message.
    tx.send(routes(&[("Open", 0), ("Gone B", 0)], true)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while trouble.lock().unwrap().as_deref() != Some("MIDI output Gone B unavailable") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(trouble.lock().unwrap().as_deref(), Some("MIDI output Gone B unavailable"));
    drop(tx);
    handle.join().unwrap();
}

#[test]
fn diagnostics_use_fixed_lateness_buckets_and_ignore_callback_subchunks() {
    let mut out = Output::default();
    let mut publisher = Publisher::new(out.view.clone(), out.metrics.clone());
    let now = Instant::now();
    let ten = Duration::from_millis(10);
    publisher.observe(DeviceTiming::new(now, None, 0), 0.010);
    publisher.observe(DeviceTiming::new(now, Some(ten), 8192), 0.010);
    publisher.observe(DeviceTiming::new(now + ten * 3, Some(ten), 0), 0.010);
    for delay in [0, 501, 999, 6_000, 25_000] {
        out.stats.record(now, now + Duration::from_micros(delay));
    }
    out.routes[0] = Routes { ports: vec![("DIN".into(), -240)], compensate: true };
    let status = out.status();
    assert_eq!(status.lateness_buckets, [1, 2, 0, 0, 1, 0, 1]);
    assert_eq!((status.sent, status.lateness_p50_us, status.lateness_p95_us, status.lateness_max_us), (5, 1000, 25000, 25000));
    assert_eq!(
        (status.reported_lead_us, status.callback_gap_max_us, status.callback_gaps_over_two_buffers, status.lead_clamps),
        (Some(10_000), 30_000, 1, 1)
    );
    assert_eq!(status.ports.get("DIN").unwrap().notes_total_us, Some(5000));
}

#[test]
fn paused_timeline_sleeps_between_locates_and_keeps_a_future_start() {
    let now = Instant::now();
    let mut timeline = crate::sync_clock::Timeline::default();
    let mut b = block(now, 0., 256., Duration::ZERO);
    b.playing = false;
    timeline.push(b);
    timeline.push(Presentation { heard_at: now + Duration::from_millis(3), ..b });
    assert!(timeline.read(now, true, 0).1.is_none());
    let next = now + Duration::from_millis(6);
    timeline.push(Presentation { pass: 2, playing: true, heard_at: next, ..b });
    assert_eq!(timeline.read(now, true, 0).1, Some(next));
}

#[test]
fn saved_external_offset_is_bounded_at_each_session_rate() {
    let base = Instant::now();
    let mut out = Output::default();
    out.routes[0].ports.push(("DIN".into(), 24_000));
    for (hz, effective, delay_ms) in [(96_000, 24_000, 250), (48_000, 12_000, 250), (32_000, 8_000, 250)] {
        let s = Session::new("s", soundcraft_time::SampleRate::new(hz).unwrap());
        out.session = Some(Arc::new(s.clone()));
        let snapshot = out.status();
        let timing = &snapshot.ports["DIN"];
        assert_eq!((timing.requested_offset_samples, timing.offset_samples), (24_000, effective));
        assert_eq!(timing.notes_total_us, Some(delay_ms * 1000));
        let mut port = active_port(24_000, false);
        let view = View::default();
        view.lock().unwrap().push(Presentation {
            sample_rate: s.sample_rate,
            samples_per_second: s.sample_rate.as_f64(),
            ..block(base, 0., 48000., Duration::ZERO)
        });
        let due = base + Duration::from_millis(delay_ms as u64);
        for at in [due - Duration::from_micros(1), due] {
            port.poll("DIN", at, &s, &view, &Stats::default(), &mut Vec::new());
        }
        assert_eq!(port.link.unwrap().messages, [(due, tick(0).to_vec())]);
    }
}

#[test]
fn stopping_an_already_stopped_presentation_does_not_expect_another_transition() {
    let mut output = Output::default();
    let (tx, requests) = channel();
    let worker = std::thread::spawn(|| {});
    let sender = WorkerSender { tx, worker: worker.thread().clone() };
    output.worker.replace((sender, worker));
    output.view.lock().unwrap().push(Presentation { playing: false, ..block(Instant::now(), 0., 0., Duration::ZERO) });
    let (audio, callback) = channel();
    output.send_transport(true, || audio.send(Cmd::Stop).is_ok());
    assert!(matches!(callback.try_recv(), Ok(Cmd::Stop)));
    assert!(matches!(requests.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
}

#[test]
fn parked_worker_shuts_down_without_a_new_audio_block() {
    let mut output = Output::default();
    let (tx, rx) = channel();
    let (opened, ready) = channel();
    let view = output.view.clone();
    let stats = output.stats.clone();
    let worker = std::thread::spawn(move || {
        drive(view, Arc::new(Session::default()), rx, Default::default(), stats, move |_| {
            opened.send(()).unwrap();
            Ok((FakePort::default(), None))
        });
    });
    let sender = WorkerSender { tx, worker: worker.thread().clone() };
    output.worker.replace((sender, worker));
    output.set_routes(RouteKind::Notes, vec![("DIN".into(), 0)], true, Pulse::boxed);
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    let (audio, _callback) = channel();
    output.send_transport(false, || audio.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).is_ok());
    let limit = Instant::now() + Duration::from_secs(4);
    while output.stats.pending_transition_timeouts.load(Relaxed) == 0 {
        assert!(Instant::now() < limit, "worker never entered its post-timeout wait");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop_within(output, IDLE_WORKER_BOUND);
}

/// The longest a test waits for a worker that is parked with no timeout. A wake that was
/// lost leaves it parked for good, so any finite bound catches it; this one is long enough
/// that a loaded machine that schedules the thread late does not fail the test.
const IDLE_WORKER_BOUND: Duration = Duration::from_secs(5);

/// Drop `output` on a helper thread, so a shutdown that never wakes the worker fails
/// the test at `bound` instead of hanging it in `join`.
fn drop_within(output: Output, bound: Duration) -> Duration {
    let (done, finished) = channel();
    let start = Instant::now();
    let dropper = std::thread::spawn(move || {
        drop(output);
        let _ = done.send(());
    });
    let finished = finished.recv_timeout(bound);
    let elapsed = start.elapsed();
    assert!(finished.is_ok(), "Output::drop did not return within {bound:?}");
    dropper.join().unwrap();
    elapsed
}

#[test]
fn repeating_route_settings_starts_a_worker_that_failed_to_start() {
    let mut output = Output::default();
    let ports = vec![("DIN".into(), 0)];
    output.set_routes(RouteKind::Notes, ports.clone(), true, Pulse::boxed);
    assert!(output.worker.is_none());
    output.configure(&Arc::new(Session::default()), &crate::queue::channel().0);
    output.set_routes(RouteKind::Notes, ports, true, Pulse::boxed);
    assert!(output.worker.is_some());
}

struct Messages(Vec<(Duration, Vec<u8>)>);
impl SyncEncoder for Messages {
    fn reset(&mut self) {}
    fn update(&mut self, _: Presentation, now: Instant, _: &Session, send: &mut dyn FnMut(Instant, &[u8])) -> Option<Instant> {
        for (delay, msg) in self.0.drain(..) {
            send(now + delay, &msg);
        }
        None
    }
}

#[test]
fn review_superseded_pass_discards_queued_events_both_before_and_at_their_deadline() {
    for change_ms in [4, 10] {
        let t = Instant::now();
        let delay = Duration::from_millis(10);
        let view = View::default();
        let s = Session::default();
        let stats = Stats::default();
        let mut port = active_port(0, false);
        port.routes[0].as_mut().unwrap().encoder = Box::new(Messages(vec![(delay, vec![0xb0, 7, 0])]));
        view.lock().unwrap().push(block(t, 0., 480., Duration::ZERO));
        port.poll("DIN", t, &s, &view, &stats, &mut vec![]);
        let changed = t + Duration::from_millis(change_ms);
        view.lock().unwrap().push(Presentation { pass: 2, ..block(changed, 4800., 480., Duration::ZERO) });
        port.poll("DIN", changed, &s, &view, &stats, &mut vec![]);
        port.poll("DIN", t + delay, &s, &view, &stats, &mut vec![]);
        assert!(port.link.unwrap().messages.is_empty(), "obsolete event at {change_ms} ms");
    }
}

#[test]
fn the_transition_wake_is_the_earliest_deadline_when_a_later_block_has_a_shorter_lead() {
    let base = Instant::now();
    let view = View::default();
    let mut timeline = view.lock().unwrap();
    timeline.push(block(base - Duration::from_millis(10), 0., 480., Duration::ZERO));
    timeline.push(block(base, 480., 480., Duration::from_millis(30)));
    timeline.push(block(base + Duration::from_millis(10), 960., 480., Duration::from_millis(5)));
    let (current, wake) = timeline.read(base, true, 0);
    assert_eq!(current.unwrap().sample, 0.);
    let earliest = base + Duration::from_millis(15);
    assert_eq!(wake, Some(earliest));
    // At that wake the later publication is the audible block.
    assert_eq!(timeline.read(earliest, true, 0).0.unwrap().sample, 960.);
}

#[test]
fn review_delay_uses_rate_of_the_audible_callback_after_an_edit() {
    let now = Instant::now();
    let out = &mut Output::default();
    out.routes[0] = Routes { ports: vec![("DIN".into(), 0)], compensate: true };
    let mut publisher = Publisher::new(out.view.clone(), out.metrics.clone());
    publisher.observe(DeviceTiming::new(now, Some(Duration::ZERO), 0), 0.01);
    publisher.publish(Presentation {
        sample_rate: soundcraft_time::SampleRate::HZ_48000,
        system_delay_samples: 4800,
        ..block(now, 0., 480., Duration::ZERO)
    });
    out.session = Some(Arc::new(Session::new("new", soundcraft_time::SampleRate::new(96_000).unwrap())));
    assert_eq!(out.status().ports["DIN"].effective_total_us, Some(100_000));
}

#[test]
fn future_messages_wait_in_the_port_queue_without_blocking_other_ports() {
    let now = Instant::now();
    let later = Duration::from_secs(2);
    let view = View::default();
    // Audio rendered past `later`: a block whose audio ran out would end what waits.
    view.lock().unwrap().push(block(now, 0., 48_000. * 3., Duration::ZERO));
    let s = Session::default();
    let stats = Stats::default();
    let mut port = active_port(0, false);
    port.routes[0].as_mut().unwrap().encoder = Box::new(Messages(vec![(later, vec![0xa1, 1, 1]), (later, vec![0xa2, 1, 1])]));
    let mut other = active_port(0, false);
    let mut buf = Vec::new();
    assert_eq!(port.poll("future", now, &s, &view, &stats, &mut buf), Some(now + later));
    assert!(port.link.as_ref().unwrap().messages.is_empty());
    other.poll("other", now, &s, &view, &stats, &mut buf);
    assert_eq!(other.link.unwrap().messages.len(), 1);
    port.poll("future", now + later, &s, &view, &stats, &mut buf);
    assert_eq!(port.link.unwrap().messages, [(now + later, vec![0xa1, 1, 1]), (now + later, vec![0xa2, 1, 1])]);
}

#[test]
fn a_full_deadline_queue_never_evicts_a_release() {
    let now = Instant::now();
    let later = Duration::from_secs(1);
    let view = View::default();
    view.lock().unwrap().push(block(now, 0., 48_000. * 3., Duration::ZERO)); // Audio rendered past the second poll.
    let mut port = active_port(0, false);
    // More future events than the queue holds, every other one a Note-Off.
    let events: Vec<_> = (0..=QUEUE + 1).map(|i| (later, if i % 2 == 0 { vec![0x80, 60, 0] } else { vec![0xb0, 1, 1] })).collect();
    let offs = events.iter().filter(|(_, m)| m[0] == 0x80).count();
    port.routes[0].as_mut().unwrap().encoder = Box::new(Messages(events));
    let stats = Stats::default();
    port.poll("DIN", now, &Session::default(), &view, &stats, &mut Vec::new());
    assert_eq!(port.failure.as_deref(), Some("DIN: MIDI output deadline queue is full"));
    port.poll("DIN", now + later, &Session::default(), &view, &stats, &mut Vec::new());
    let sent = port.link.unwrap().messages;
    assert!(sent.len() <= QUEUE, "the queue made room");
    assert_eq!(sent.iter().filter(|(_, m)| m[0] == 0x80).count(), offs, "every Note-Off was kept");
}

#[test]
fn every_sustain_off_value_is_a_release_and_pedal_down_is_not() {
    // MIDI 1.0: CC 64 values 0-63 are off, 64-127 on.
    for (value, release) in [(0, true), (63, true), (64, false), (127, false)] {
        assert_eq!(releases(&[0xb3, 64, value]), release, "{value}");
    }
}

#[test]
fn a_deadline_queue_full_of_releases_takes_no_more_than_releases() {
    let now = Instant::now();
    let later = Duration::from_secs(1);
    let view = View::default();
    view.lock().unwrap().push(block(now, 0., 48_000. * 3., Duration::ZERO)); // Audio rendered past the second poll.
    let mut port = active_port(0, false);
    // A full queue of releases, then a Note-On and a controller: no room for them.
    let mut events: Vec<_> = (0..QUEUE).map(|i| (later, vec![0x80, (i % 128) as u8, 0])).collect();
    events.push((later, vec![0x90, 60, 100]));
    events.push((later, vec![0xb0, 64, 127]));
    // A release still gets in.
    events.push((later, vec![0xb0, 64, 10]));
    port.routes[0].as_mut().unwrap().encoder = Box::new(Messages(events));
    let stats = Stats::default();
    port.poll("DIN", now, &Session::default(), &view, &stats, &mut Vec::new());
    assert_eq!(port.future.len(), QUEUE + 1, "only the release went past the limit");
    assert_eq!(port.failure.as_deref(), Some("DIN: MIDI output deadline queue is full"));
    port.poll("DIN", now + later, &Session::default(), &view, &stats, &mut Vec::new());
    let sent = port.link.unwrap().messages;
    assert!(sent.iter().all(|(_, m)| releases(m)), "{sent:?}");
}

#[test]
fn extended_messages_are_delivered_and_oversized_messages_are_reported() {
    let now = Instant::now();
    let view = View::default();
    view.lock().unwrap().push(block(now, 0., 480., Duration::ZERO));
    let mut port = active_port(0, false);
    let packet = |len| {
        let mut m = vec![0; len];
        m[0] = 0xf0;
        m[len - 1] = 0xf7;
        m
    };
    port.routes[0].as_mut().unwrap().encoder = Box::new(Messages(vec![(Duration::ZERO, packet(13)), (Duration::ZERO, packet(17))]));
    let stats = Stats::default();
    port.poll("DIN", now, &Session::default(), &view, &stats, &mut Vec::new());
    assert_eq!(stats.oversized_dropped.load(Relaxed), 1);
    assert_eq!(port.link.unwrap().messages, [(now, packet(13))]);
    assert_eq!(port.failure.as_deref(), Some("DIN: MIDI message longer than 16 bytes dropped"));
}

#[test]
fn compensation_includes_the_mixer_system_delay_when_delay_compensation_is_on() {
    let base = Instant::now();
    let session = Session::default();
    for (system_delay_samples, compensate, delay_ms) in [(0, true, 20), (4800, true, 120), (4800, false, 0)] {
        let view = View::default();
        view.lock().unwrap().push(Presentation { system_delay_samples, ..block(base, 0., 480., Duration::from_millis(20)) });
        let mut port = active_port(0, compensate);
        let stats = Stats::default();
        let due = base + Duration::from_millis(delay_ms);
        for ms in 0..=120 {
            port.poll("DIN", base + Duration::from_millis(ms), &session, &view, &stats, &mut Vec::new());
        }
        assert_eq!(port.link.unwrap().messages.first(), Some(&(due, tick(0).to_vec())));
    }
}

#[test]
fn the_mixer_delay_passes_at_the_playback_speed() {
    // 4800 samples of mixer delay at 48 kHz are 100 ms at 1x, 50 ms at 2x: the transport plays
    // the mixer's output at twice the rate. The device lead (20 ms) is wall-clock time.
    let base = Instant::now();
    let session = Session::default();
    for (samples_per_second, delay_ms) in [(48_000., 120), (96_000., 70)] {
        let view = View::default();
        let b = block(base, 0., 480., Duration::from_millis(20));
        view.lock().unwrap().push(Presentation { system_delay_samples: 4800, samples_per_second, ..b });
        let mut port = active_port(0, true);
        let stats = Stats::default();
        for ms in 0..=120 {
            port.poll("DIN", base + Duration::from_millis(ms), &session, &view, &stats, &mut Vec::new());
        }
        let due = base + Duration::from_millis(delay_ms);
        assert_eq!(port.link.unwrap().messages.first(), Some(&(due, tick(0).to_vec())), "{samples_per_second}");
        // The reported total uses the same conversion.
        let out = &mut Output::default();
        out.routes[0] = Routes { ports: vec![("DIN".into(), 0)], compensate: true };
        let mut publisher = Publisher::new(out.view.clone(), out.metrics.clone());
        publisher.observe(DeviceTiming::new(base, Some(Duration::from_millis(20)), 0), 0.01);
        publisher.publish(Presentation { system_delay_samples: 4800, samples_per_second, ..block(base, 0., 480., Duration::from_millis(20)) });
        assert_eq!(out.status().ports["DIN"].effective_total_us, Some(delay_ms as i64 * 1000), "{samples_per_second}");
    }
}

#[test]
fn unavailable_session_generations_are_ineligible_and_report_backlog_drops() {
    use crate::sync_clock::MAX_REVISIONS;
    let (cmd, _rx) = crate::queue::channel();
    let mut out = Output::default();
    out.stats.connected().insert("DIN".into());
    let s = Arc::new(Session::default());
    for generation in 1..=MAX_REVISIONS + 1 {
        assert_eq!(out.configure(&s, &cmd), generation as u64);
    }
    let latest = out.generation;
    let mut timeline = out.view.lock().unwrap();
    assert!(timeline.map(1).is_none());
    assert_eq!(timeline.map(2).unwrap().generation, 2);
    timeline.retire_before(latest);
    assert!(timeline.map(2).is_none());
    drop(timeline);
    assert_eq!(out.status().session_backlog_drops, 1);
}

#[test]
fn concurrent_delivery_stats_keep_every_event_and_the_largest_delay() {
    let stats = Stats::default();
    let at = Instant::now();
    std::thread::scope(|threads| {
        for writer in 0..4 {
            let stats = &stats;
            threads.spawn(move || {
                for i in 0..1000 {
                    stats.record(at, at + Duration::from_micros((999 - i) * 4 + writer));
                }
            });
        }
    });
    assert_eq!(stats.sent.load(Relaxed), 4000);
    assert_eq!(stats.max.load(Relaxed), 3999);
    assert_eq!(stats.buckets.iter().map(|value| value.load(Relaxed)).sum::<u64>(), 4000);
}

#[test]
fn track_note_offs_survive_a_pass_change_through_the_port() {
    use soundcraft_model::{ChannelFormat, Clip, MidiOutput, TrackKind};
    let base = Instant::now();
    let mut s = Session::new("t", soundcraft_time::SampleRate::HZ_48000);
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 9600 };
    let seq = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "m", 0, 480_000, seq));
    MidiOutput::store(&mut s.edit, t, Some(MidiOutput { device: "DIN", channel: 0 }));
    let view = View::default();
    view.lock().unwrap().push(block(base, 0., 48_000., Duration::ZERO));
    let mut port = active_port(0, false);
    port.routes[0].as_mut().unwrap().encoder = crate::track_midi::TrackMidi::boxed("DIN");
    let stats = Stats::default();
    port.poll("DIN", base + Duration::from_millis(5), &s, &view, &stats, &mut Vec::new());
    // A locate starts a new pass while the note sounds; the old pass's queue is discarded.
    view.lock().unwrap().push(Presentation { pass: 2, origin: 96_000, ..block(base + Duration::from_millis(10), 96_000., 48_000., Duration::ZERO) });
    port.poll("DIN", base + Duration::from_millis(11), &s, &view, &stats, &mut Vec::new());
    let sent: Vec<_> = port.link.unwrap().messages.into_iter().map(|(_, m)| m).collect();
    assert_eq!(sent, [vec![0x90, 60, 100], vec![0x80, 60, 0]]);
}

// MIDI Beat Clock and MIDI Time Code routes, and behaviour that needs two route kinds on one
// port.

const BEAT_CLOCK: usize = RouteKind::BeatClock as usize;
const MTC: usize = RouteKind::Mtc as usize;
fn cursor(_: &str) -> Box<dyn SyncEncoder> {
    Box::<Cursor>::default()
}
/// A connected port with only a Beat Clock route.
fn clock_port(offset: i64, compensate: bool) -> Port<FakePort> {
    let mut port = active_port(offset, compensate);
    port.routes = [None, Some(Route { map: None, offset, compensate, encoder: cursor(""), ran_out: None }), None];
    port
}
fn beats(ports: Vec<(String, i64)>, compensate: bool) -> Update {
    Update::Routes(RouteKind::BeatClock, ports, compensate, cursor)
}

/// On Windows, set SOUNDCRAFT_LOOPBACK_IN and SOUNDCRAFT_LOOPBACK_OUT to the
/// exact names of a dedicated virtual cable. The Unix paths create their own port.
#[test]
#[ignore = "requires an OS MIDI loopback driver"]
fn beat_clock_reaches_a_virtual_midi_receiver() {
    use midir::{Ignore, MidiInput};
    let mut input = MidiInput::new("SoundCraft test receiver").unwrap();
    input.ignore(Ignore::None);
    let (events, observed) = channel();
    let record = move |_: u64, msg: &[u8], _: &mut ()| {
        let _ = events.send(msg.to_vec());
    };
    #[cfg(target_os = "windows")]
    let (_reader, name) = {
        let name = std::env::var("SOUNDCRAFT_LOOPBACK_IN").expect("specify a dedicated virtual MIDI input");
        let mut matching = input.ports().into_iter().filter(|p| input.port_name(p).is_ok_and(|n| n == name));
        let p = matching.next().expect("specified input not found");
        assert!(matching.next().is_none());
        (input.connect(&p, "receive clock", record, ()).unwrap(), std::env::var("SOUNDCRAFT_LOOPBACK_OUT").expect("specify its virtual MIDI output"))
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let (_reader, name) = {
        use midir::os::unix::VirtualInput;
        let unique = format!("SoundCraft G11 probe {}", std::process::id());
        let reader = input.create_virtual(&unique, record, ()).unwrap();
        let list = crate::midi_sync_outputs().unwrap();
        let name = list.into_iter().find(|n| n.contains(&unique)).expect("OS did not publish the virtual destination");
        (reader, name)
    };
    let ready = Instant::now() + Duration::from_millis(40);
    let view = View::default();
    view.lock().unwrap().push(Presentation {
        generation: 0,
        sample_rate: soundcraft_time::SampleRate::default(),
        system_delay_samples: 0,
        pass: 1,
        origin: 0,
        playing: true,
        sample: 0.,
        limit: 4000.,
        samples_per_second: 48_000.,
        heard_at: ready,
        looped: None,
        end: None,
        lead: Some(Duration::ZERO),
    });
    let (tx, rx) = channel();
    let registry = ports::Registry::default();
    let worker =
        std::thread::spawn(move || drive(view, Arc::new(Session::default()), rx, Arc::default(), Arc::default(), |name| registry.connect(name)));
    tx.send(beats(vec![(name, 0)], true)).unwrap();
    assert_eq!(observed.recv_timeout(Duration::from_secs(2)).unwrap(), [START]);
    assert_eq!(observed.recv_timeout(Duration::from_secs(2)).unwrap(), [CLOCK]);
    drop(tx);
    worker.join().unwrap();
}

#[test]
fn paired_and_periodic_buffers_preserve_grid_without_relocations() {
    let base = Instant::now();
    for bpm in [60., 120., 180.] {
        for frames in [64usize, 256, 1024] {
            for paired in [false, true] {
                let lead = Duration::from_millis(30);
                let view = View::default();
                let mut session = Session::default();
                session.tempo.set_tempo(0, bpm).unwrap();
                let mut port = clock_port(0, true);
                let stats = Stats::default();
                let mut pending = Vec::new();
                let mut frame = 0;
                let mut stamps = Vec::new();
                for ms in 0..=2030 {
                    let now = base + Duration::from_millis(ms);
                    while frame as f64 / 48_000. <= ms as f64 / 1000. {
                        for _ in 0..if paired { 2 } else { 1 } {
                            view.lock().unwrap().push(block(
                                base + Duration::from_secs_f64(frame as f64 / 48_000.),
                                frame as f64,
                                frames as f64,
                                lead,
                            ));
                            frame += frames;
                        }
                    }
                    port.poll("virtual", now, &session, &view, &stats, &mut pending);
                    for (due, msg) in port.link.as_mut().unwrap().messages.drain(..) {
                        match msg.as_slice() {
                            [CLOCK] => stamps.push(now),
                            [START] => assert_eq!(due, base + lead),
                            other => panic!("unwanted transport {other:?} at {bpm}"),
                        }
                    }
                }
                let ideal = 60. / (24. * bpm);
                assert!(stamps.len().abs_diff((2. / ideal) as usize + 1) <= 1);
                assert!(stamps.windows(2).all(|p| (p[1] - p[0]).as_secs_f64() < 2. * ideal));
            }
        }
    }
}

#[test]
fn a_single_client_port_is_shared_and_send_errors_trigger_reconnect() {
    struct Quarter;
    impl SyncEncoder for Quarter {
        fn reset(&mut self) {}
        fn update(&mut self, _b: Presentation, now: Instant, _s: &Session, send: &mut dyn FnMut(Instant, &[u8])) -> Option<Instant> {
            send(now, &[0xf1, 0]);
            None
        }
    }
    struct Sink {
        fail: bool,
        events: Sender<Vec<u8>>,
    }
    impl SyncPort for Sink {
        fn send_at(&mut self, _at: Instant, b: &[u8]) -> Result<Instant, String> {
            if self.fail {
                return Err("device disappeared".into());
            }
            self.events.send(b.to_vec()).unwrap();
            Ok(Instant::now())
        }
    }
    let now = Instant::now();
    let view = View::default();
    view.lock().unwrap().push(block(now, 0., 0., Duration::ZERO));
    // The callback goes on at the start of the song: a block that ran out keeps the clock quiet.
    let playing = view.clone();
    let next = |got: &Receiver<Vec<u8>>| {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            playing.lock().unwrap().push(block(Instant::now(), 0., 0., Duration::ZERO));
            match got.recv_timeout(Duration::from_millis(20)) {
                Ok(message) => return message,
                Err(e) => assert!(Instant::now() < deadline, "{e}"),
            }
        }
    };
    let (tx, rx) = channel();
    let (evt, got) = channel();
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let trouble = Arc::new(Mutex::new(None));
    let status = trouble.clone();
    let stats = Arc::new(Stats::default());
    let metrics = stats.clone();
    let handle = std::thread::spawn(move || {
        drive(view, Arc::new(Session::default()), rx, status, metrics, move |_| {
            let attempt = count.fetch_add(1, Relaxed);
            Ok((Sink { fail: attempt == 0, events: evt.clone() }, None))
        })
    });
    tx.send(beats(vec![("DIN".into(), 0)], true)).unwrap();
    // The error is published by the worker thread, which a loaded machine may schedule late.
    let deadline = Instant::now() + Duration::from_secs(4);
    while trouble.lock().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(trouble.lock().unwrap().as_deref(), Some("DIN: device disappeared"));
    assert!(!stats.connected().contains("DIN"));
    let mut bytes = Vec::new();
    while !bytes.contains(&vec![CLOCK]) {
        bytes.push(next(&got));
    }
    assert!(stats.connected().contains("DIN"));
    tx.send(Update::Encoder(Some(("DIN".into(), 0)), true, Box::new(Quarter))).unwrap();
    while !bytes.contains(&vec![0xf1, 0]) {
        bytes.push(next(&got));
    }
    assert!(bytes.contains(&vec![START]) && bytes.contains(&vec![CLOCK]));
    assert_eq!(attempts.load(Relaxed), 2, "one failed connection and one shared replacement");
    drop(tx);
    handle.join().unwrap();
}

#[test]
fn late_worker_catches_up_with_spaced_clocks_or_resumes_once_at_the_next_spp() {
    let base = Instant::now();
    let view = View::default();
    view.lock().unwrap().push(block(base, 0., 48_000., Duration::ZERO));
    let mut port = clock_port(0, true);
    let stats = Stats::default();
    let mut emitted = Vec::new();
    for ms in [0, 43, 43, 44, 45, 500, 501] {
        port.poll("fake", base + Duration::from_millis(ms), &Session::default(), &view, &stats, &mut Vec::new());
        for (_, msg) in port.link.as_mut().unwrap().messages.drain(..) {
            emitted.push((ms, msg));
        }
    }
    assert!(emitted.contains(&(43, vec![CLOCK])) && emitted.contains(&(44, vec![CLOCK])));
    assert_eq!(emitted.iter().filter(|(_, m)| m == &[STOP]).count(), 1);
    assert!(emitted.contains(&(500, vec![CONTINUE])));
    assert_eq!(stats.catch_up_sends.load(Relaxed), 1);
}

#[test]
fn receiver_recovers_grid_through_jitter_quantised_wakes_and_worker_stalls() {
    // At 120 BPM the ideal period is 20.833 ms. The virtual receiver knows only
    // MIDI bytes, the grid rate, and the timestamps recorded at the output port.
    for quantum_us in [1_000u64, 15_625] {
        for stall_ms in [0u64, 50, 200, 1000] {
            let base = Instant::now();
            let lead = Duration::from_millis(30);
            let view = View::default();
            let stats = Stats::default();
            let session = Session::default();
            let mut port = clock_port(0, true);
            let mut pending = Vec::new();
            let mut sample = 0i64;
            let mut seed = 37u32;
            let mut publish_us = 0i64;
            let mut wake = 0u64;
            let mut pulse = 0i64;
            let mut relaunches = 0;
            let mut clocks = 0;
            let mut last_stamp = None;
            let mut gap = Duration::ZERO;
            let mut recovery_pulses = 0;
            let recovery = 1_000_000 + stall_ms * 1000;
            for us in (0..=3_030_000).step_by(125) {
                let now = base + Duration::from_micros(us);
                while publish_us <= us as i64 {
                    view.lock().unwrap().push(block(base + Duration::from_secs_f64(sample as f64 / 48_000.), sample as f64, 256., lead));
                    sample += 256;
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    publish_us = sample * 1_000_000 / 48_000 + i64::from(seed % 6001) - 3000;
                }
                // A queued control wake can run between timer ticks immediately after a stall.
                let extra_wake = stall_ms > 0 && (recovery..recovery + 4_000).contains(&us);
                if (us < wake && !extra_wake) || (1_000_000..recovery).contains(&us) {
                    continue;
                }
                wake = us + quantum_us;
                port.poll("virtual", now, &session, &view, &stats, &mut pending);
                for (stamp, m) in port.link.as_mut().unwrap().messages.drain(..) {
                    match m.as_slice() {
                        [START] => pulse = 0,
                        [STOP] => relaunches += 1,
                        [0xf2, lo, hi] => pulse = 6 * (i64::from(*lo) + 128 * i64::from(*hi)),
                        [CONTINUE] => {}
                        [CLOCK] => {
                            if let Some(last) = last_stamp {
                                gap = gap.max(now - last);
                                if extra_wake {
                                    assert!(now - last >= Duration::from_millis(1), "burst at {us} us");
                                    recovery_pulses += 1;
                                }
                            }
                            last_stamp = Some(now);
                            let ideal = base + lead + Duration::from_secs_f64(pulse as f64 / 48.);
                            if us >= recovery + 50_000 {
                                assert!(
                                    now.saturating_duration_since(ideal).max(ideal.saturating_duration_since(now))
                                        <= Duration::from_micros(quantum_us + 125),
                                    "actual pulse {pulse} at {us} us"
                                );
                            }
                            if pulse % 6 == 0 {
                                // A first F8 bundled with Continue can arrive late by one worker tick.
                                let diff = if stamp >= ideal { stamp - ideal } else { ideal - stamp };
                                assert!(diff <= Duration::from_micros(quantum_us + 125), "pulse {pulse}, error {diff:?}");
                            }
                            clocks += 1;
                            pulse += 1;
                        }
                        unexpected => panic!("unexpected receiver message {unexpected:?}"),
                    }
                }
            }
            assert!(recovery_pulses < crate::sync_clock::RELAUNCH_PULSES);
            assert_eq!(relaunches, usize::from(stall_ms >= 200));
            // Each relaunch resumes the receiver with exactly one Song Position Pointer.
            assert_eq!(stats.position_sends.load(Relaxed), relaunches as u64);
            if stall_ms < 200 {
                assert!(i64::abs_diff(clocks, 145) <= 1);
            }
            assert!(gap <= Duration::from_millis(stall_ms + 42 + if stall_ms >= 200 { 125 } else { 0 }));
        }
    }
}

#[test]
fn input_wakes_reread_an_idle_timeline_without_periodic_polling() {
    for has_port in [false, true] {
        let stats = Arc::new(Stats::default());
        let observed = stats.clone();
        let (tx, rx) = channel();
        let (opened, ready) = channel();
        let worker = std::thread::spawn(move || {
            drive(View::default(), Arc::new(Session::default()), rx, Default::default(), observed, move |_| {
                opened.send(()).unwrap();
                Ok((FakePort::default(), None))
            });
        });
        let tx = WorkerSender { tx, worker: worker.thread().clone() };
        if has_port {
            tx.send(beats(vec![("DIN".into(), 0)], true)).unwrap();
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
            // Let the initial configuration's transport grace expire.
            std::thread::sleep(Duration::from_millis(200));
        }
        let before = stats.iterations.load(Relaxed);
        if !has_port {
            tx.send(Update::Wake(None, false)).unwrap();
        }
        let pending = Arc::new(AtomicBool::new(false));
        for _ in 0..50 {
            tx.send(Update::InputWake(pending.clone())).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(tx);
        worker.thread().unpark();
        worker.join().unwrap();
        let iterations = stats.iterations.load(Relaxed) - before;
        assert!((50..=60).contains(&iterations), "{iterations} iterations for 50 input wakes, configured port: {has_port}");
    }
}

#[test]
fn idle_worker_starts_the_device_when_play_publishes_after_a_long_buffer() {
    struct Sink(Sender<Vec<u8>>);
    impl SyncPort for Sink {
        fn send_at(&mut self, _: Instant, bytes: &[u8]) -> Result<Instant, String> {
            self.0.send(bytes.to_vec()).map_err(|e| e.to_string())?;
            Ok(Instant::now())
        }
    }
    for delay in [180, 600, 2500] {
        let view = View::default();
        let publisher = Publisher::new(view.clone(), Arc::default());
        let stopped = Presentation { pass: 0, playing: false, ..block(Instant::now(), 0., 0., Duration::ZERO) };
        publisher.publish(stopped);
        let stats = Arc::new(Stats::default());
        let metrics = stats.clone();
        let (tx, rx) = channel();
        let (events, received) = channel();
        let (open, ready) = channel();
        let worker = std::thread::spawn(move || {
            drive(view, Arc::new(Session::default()), rx, Default::default(), stats, |_| {
                open.send(()).unwrap();
                Ok((Sink(events.clone()), None))
            })
        });
        tx.send(beats(vec![("DIN".into(), 0)], true)).unwrap();
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        tx.send(Update::Wake(Some((stopped.pass, stopped.playing)), false)).unwrap();
        std::thread::sleep(Duration::from_millis(delay));
        if delay > 2000 {
            assert_eq!(metrics.pending_transition_timeouts.load(Relaxed), 1);
            let before = metrics.iterations.load(Relaxed);
            // The audio device keeps publishing stopped frames. They must not cause polling.
            for _ in 0..50 {
                publisher.publish(Presentation { heard_at: Instant::now(), ..stopped });
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(metrics.iterations.load(Relaxed), before);
        }
        let started = Instant::now();
        // The audio callback may skip a contended publication. This fixture exercises
        // the single transition the worker sees once a playing block actually arrives.
        let deadline = started + Duration::from_secs(1);
        loop {
            if let Ok(mut timeline) = publisher.view.try_lock() {
                let playing = block(Instant::now(), 0., 480., Duration::ZERO);
                timeline.push(playing);
                assert_eq!(timeline.transport_state(), Some((playing.pass, true)));
                break;
            }
            assert!(Instant::now() < deadline, "fixture could not publish the playing block");
            std::thread::yield_now();
        }
        assert_eq!(received.recv_timeout(Duration::from_secs(1)).ok(), Some(vec![START]), "Play delayed by {delay} ms");
        assert_eq!(received.recv_timeout(Duration::from_secs(1)).ok(), Some(vec![CLOCK]));
        eprintln!("Play delayed by {delay} ms: Start + F8 in {:?}", started.elapsed());
        drop(tx);
        worker.join().unwrap();
    }
}

#[test]
fn a_stop_the_callback_never_answers_ends_the_playing_block_when_no_port_is_connected() {
    let view = View::default();
    let publisher = Publisher::new(view.clone(), Arc::default());
    let playing = block(Instant::now(), 0., 480., Duration::ZERO);
    publisher.publish(playing);
    let stats = Arc::new(Stats::default());
    let (tx, rx) = channel();
    let worker = {
        let view = view.clone();
        std::thread::spawn(move || drive(view, Arc::new(Session::default()), rx, Default::default(), stats, |_| Ok((FakePort::default(), None))))
    };
    let tx = WorkerSender { tx, worker: worker.thread().clone() };
    tx.send(Update::Wake(Some((playing.pass, true)), true)).unwrap();
    let limit = Instant::now() + Duration::from_secs(5);
    while view.lock().unwrap().transport_state() == Some((playing.pass, true)) {
        assert!(Instant::now() < limit, "the playing block outlived the unanswered Stop");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(view.lock().unwrap().transport_state(), Some((playing.pass, false)));
    drop(tx);
    worker.join().unwrap();
}

#[test]
fn a_non_grid_start_published_before_the_worker_reads_wake_does_not_time_out() {
    let mut output = Output::default();
    let view = output.view.clone();
    let stats = output.stats.clone();
    let initial = Presentation { pass: 0, playing: false, ..block(Instant::now(), 0., 0., Duration::ZERO) };
    output.view.lock().unwrap().push(initial);
    let (tx, rx) = channel();
    let (opened, ready) = channel();
    let (release, paused) = channel();
    let worker = std::thread::spawn(move || {
        drive(view, Arc::new(Session::default()), rx, Default::default(), stats, move |_| {
            opened.send(()).unwrap();
            paused.recv().unwrap();
            Ok((FakePort::default(), None))
        });
    });
    let sender = WorkerSender { tx, worker: worker.thread().clone() };
    output.worker.replace((sender, worker));
    output.set_routes(RouteKind::BeatClock, vec![("DIN".into(), 0)], false, cursor);
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    let (audio, callback) = channel();
    output.send_transport(false, || audio.send(Cmd::Play { id: 0, from: 47_125, end: None, looped: None }).is_ok());
    assert!(matches!(callback.try_recv(), Ok(Cmd::Play { id: 0, from: 47_125, .. })));
    output.view.lock().unwrap().push(Presentation { origin: 47_125, ..block(Instant::now(), 47_125., 4_800., Duration::ZERO) });
    release.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(2400));
    assert!(output.stats.sent.load(Relaxed) >= 3, "expected SPP, Continue and Clock");
    assert_eq!(output.stats.pending_transition_timeouts.load(Relaxed), 0);
}

#[test]
fn parked_worker_handles_control_and_shutdown_without_a_new_audio_block() {
    let mut output = Output::default();
    let (tx, rx) = channel();
    let (opened, ready) = channel();
    let view = output.view.clone();
    let stats = output.stats.clone();
    let worker = std::thread::spawn(move || {
        drive(view, Arc::new(Session::default()), rx, Default::default(), stats, move |_| {
            opened.send(()).unwrap();
            Ok((FakePort::default(), None))
        });
    });
    let sender = WorkerSender { tx, worker: worker.thread().clone() };
    output.wake_tx.lock().unwrap().replace(sender.clone());
    output.worker.replace((sender, worker));
    output.set_routes(RouteKind::BeatClock, vec![("DIN".into(), 0)], true, cursor);
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    let (audio, _callback) = channel();
    output.send_transport(false, || audio.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).is_ok());
    let limit = Instant::now() + Duration::from_secs(4);
    while output.stats.pending_transition_timeouts.load(Relaxed) == 0 {
        assert!(Instant::now() < limit, "worker never entered its post-timeout wait");
        std::thread::sleep(Duration::from_millis(5));
    }
    let wake = output.waker();
    wake();
    let limit = Instant::now() + IDLE_WORKER_BOUND;
    while output.pending_wake.load(Relaxed) {
        assert!(Instant::now() < limit, "input control failed to wake the parked worker");
        std::thread::yield_now();
    }
    drop_within(output, IDLE_WORKER_BOUND);
}

#[test]
fn a_port_shared_with_notes_reports_the_beat_clock_offset_and_limit() {
    let base = Instant::now();
    let lead = Duration::from_millis(20);
    for (clock_offset, notes_offset, limited) in [(-4800, 0, true), (0, -4800, false)] {
        let mut out = Output::default();
        out.routes[0] = Routes { ports: vec![("DIN".into(), notes_offset)], compensate: true };
        out.routes[BEAT_CLOCK] = Routes { ports: vec![("DIN".into(), clock_offset)], compensate: true };
        Publisher::new(out.view.clone(), out.metrics.clone()).observe(DeviceTiming::new(base, Some(lead), 0), 0.01);
        out.view.lock().unwrap().push(block(base, 0., 480., lead));
        let status = out.status();
        let info = &status.ports["DIN"];
        assert!(info.notes_enabled && info.beat_clock_enabled);
        assert_eq!(info.requested_offset_samples, clock_offset);
        assert_eq!(info.advance_limited, limited);
    }
}

#[test]
fn negative_offset_is_limited_to_the_output_lead_and_reported() {
    let base = Instant::now();
    let session = Session::default();
    for (offset, compensate, system_delay_samples, expected_us) in [(-4800, true, 0, 1000), (-480, false, 0, 0), (-4800, true, 2400, 1000)] {
        let lead = Duration::from_millis(20);
        let view = View::default();
        let mut port = clock_port(offset, compensate);
        let stats = Stats::default();
        let mut seen = Vec::new();
        for us in (0..=500_000).step_by(250) {
            let now = base + Duration::from_micros(us);
            if us % 10_000 == 0 {
                view.lock().unwrap().push(Presentation { system_delay_samples, ..block(now, us as f64 * 0.048, 480., lead) });
            }
            port.poll("DIN", now, &session, &view, &stats, &mut Vec::new());
            for (_, msg) in port.link.as_mut().unwrap().messages.drain(..) {
                if msg == [CLOCK] {
                    seen.push(us);
                }
            }
        }
        let mut out = Output::default();
        out.routes[BEAT_CLOCK].ports.push(("DIN".into(), offset));
        out.routes[BEAT_CLOCK].compensate = compensate;
        Publisher::new(out.view.clone(), out.metrics.clone()).observe(DeviceTiming::new(base, Some(lead), 0), 0.01);
        out.view.lock().unwrap().push(Presentation { system_delay_samples, ..block(base, 0., 480., lead) });
        let status = out.status();
        let info = &status.ports["DIN"];
        assert!(info.advance_limited);
        assert_eq!(info.requested_offset_samples, offset);
        assert_eq!(info.device_lead_us, Some(20_000));
        assert_eq!(info.system_delay_samples, system_delay_samples as u64);
        assert_eq!(info.effective_total_us, Some(expected_us as i64));
        assert!(seen.len() >= 24);
        for (i, &actual) in seen.iter().enumerate() {
            let ideal = expected_us + (i as f64 * 1e6 / 48.).round() as u64;
            assert!(actual.abs_diff(ideal) <= 1500, "pulse {i} at {actual} us, expected {ideal}");
        }
        for pair in seen.windows(2) {
            assert!((pair[1] - pair[0]).abs_diff(20833) <= 1500);
        }
    }
}

#[test]
fn a_wrap_at_the_buffer_limit_waits_for_the_next_snapshot() {
    let base = Instant::now();
    let session = Session::default();
    for roll in [false, true] {
        let view = View::default();
        let r = soundcraft_time::Range::new(0, 4800);
        let b = Presentation { looped: Some(r), ..block(base, 4320., 480., Duration::ZERO) };
        view.lock().unwrap().push(b);
        let mut port = clock_port(0, true);
        let stats = Stats::default();
        port.poll("DIN", base, &session, &view, &stats, &mut Vec::new());
        port.link.as_mut().unwrap().messages.clear();
        let boundary = base + Duration::from_millis(10);
        port.poll("DIN", boundary, &session, &view, &stats, &mut Vec::new());
        assert!(port.link.as_ref().unwrap().messages.is_empty(), "speculative loop transport");
        view.lock().unwrap().push(Presentation { pass: 2, playing: roll, ..block(boundary, 0., 480., Duration::ZERO) });
        port.poll("DIN", boundary, &session, &view, &stats, &mut Vec::new());
        let got: Vec<_> = port.link.unwrap().messages.into_iter().map(|(_, msg)| msg[0]).collect();
        // Stopped at the loop start on a new pass, the receiver is told that position.
        assert_eq!(got, if roll { vec![STOP, START, CLOCK] } else { vec![STOP, 0xf2] });
    }
}

#[test]
fn review_failed_transport_stop_is_retried_before_new_pass_start() {
    struct FailsOnce(bool, Vec<Vec<u8>>);
    impl SyncPort for FailsOnce {
        fn send_at(&mut self, at: Instant, msg: &[u8]) -> Result<Instant, String> {
            if msg == [STOP] && std::mem::take(&mut self.0) {
                return Err("port unavailable".into());
            }
            self.1.push(msg.to_vec());
            Ok(at)
        }
    }
    let now = Instant::now();
    let old = clock_port(0, false);
    let mut port = Port {
        link: Some(FailsOnce(true, vec![])),
        retry: now,
        routes: old.routes,
        future: vec![],
        stop_pending: false,
        timing_epochs: [0; ROUTE_KINDS],
        waiting_for_timing: false,
        failure: None,
        opened: true,
    };
    let view = View::default();
    let s = Session::default();
    let stats = Stats::default();
    for (ms, play) in [(0, false), (1, true), (2, false), (1002, true)] {
        let t = now + Duration::from_millis(ms);
        view.lock().unwrap().push(Presentation { pass: ms, playing: play, ..block(t, 0., 480., Duration::ZERO) });
        if ms == 1002 {
            assert!(port.link.is_none());
            port.link = Some(FailsOnce(false, vec![]));
            port.routes[BEAT_CLOCK].as_mut().unwrap().encoder.reset();
        }
        port.poll("DIN", t, &s, &view, &stats, &mut vec![]);
    }
    assert_eq!(port.link.unwrap().1, [vec![STOP], vec![START], vec![CLOCK]]);
}

#[test]
fn a_send_failure_retains_an_undelivered_stop_but_not_a_delivered_one() {
    struct FailsOnClock(bool, Vec<Vec<u8>>);
    impl SyncPort for FailsOnClock {
        fn send_at(&mut self, at: Instant, msg: &[u8]) -> Result<Instant, String> {
            if msg == [CLOCK] && self.0 {
                return Err("port unavailable".into());
            }
            self.1.push(msg.to_vec());
            Ok(at)
        }
    }
    let now = Instant::now();
    let view = View::default();
    view.lock().unwrap().push(block(now, 0., 480., Duration::ZERO));
    for (batch, retained) in [([CLOCK, STOP], true), ([STOP, CLOCK], false)] {
        let encoder = Messages(batch.iter().map(|&m| (Duration::ZERO, vec![m])).collect());
        let mut port = Port {
            link: Some(FailsOnClock(true, vec![])),
            retry: now,
            routes: [None, Some(Route { map: None, offset: 0, compensate: false, encoder: Box::new(encoder), ran_out: None }), None],
            future: vec![],
            stop_pending: false,
            timing_epochs: [0; ROUTE_KINDS],
            waiting_for_timing: false,
            failure: None,
            opened: true,
        };
        port.poll("DIN", now, &Session::default(), &view, &Stats::default(), &mut vec![]);
        assert!(port.link.is_none());
        assert_eq!(port.stop_pending, retained, "{batch:?}");
    }
}

/// A drum machine behind a USB interface keeps playing when the interface is lost.
#[test]
fn a_clock_port_lost_while_rolling_is_sent_stop_first_when_it_is_back() {
    for (unlisted, playing) in [(true, true), (true, false), (false, true), (false, false)] {
        let now = Instant::now();
        let view = View::default();
        let s = Session::default();
        let stats = Stats::default();
        let mut gone = |_: &str| Err::<(FakePort, Option<String>), _>("MIDI output DIN unavailable".to_string());
        let mut back = |_: &str| Ok((FakePort::default(), None));
        let mut p = clock_port(0, false);
        p.retry = now;
        view.lock().unwrap().push(block(now, 0., 480., Duration::ZERO));
        p.poll("DIN", now, &s, &view, &stats, &mut vec![]);
        if unlisted {
            // Like CoreMIDI, the fake port accepts what is sent to it after it has left.
            keep_open("DIN", &mut p, Some(&BTreeSet::new()), now, &stats, &mut gone);
        } else {
            p.disconnect("DIN", "DIN: send failed".into(), now, &stats);
        }
        assert!(p.link.is_none());
        let later = now + Duration::from_secs(3);
        let at = 96_000;
        let mut current = block(later, at as f64, 480., Duration::ZERO);
        if !playing {
            current = Presentation { pass: 2, playing, origin: at, ..current };
        }
        view.lock().unwrap().push(current);
        keep_open("DIN", &mut p, None, later, &stats, &mut back);
        p.poll("DIN", later, &s, &view, &stats, &mut vec![]);
        let sent: Vec<_> = p.link.unwrap().messages.into_iter().map(|(_, m)| m).collect();
        assert_eq!(sent.first(), Some(&vec![STOP]), "unlisted {unlisted}, playing {playing}: {sent:?}");
        assert_eq!(sent.contains(&vec![CONTINUE]), playing, "unlisted {unlisted}: {sent:?}");
    }
}

#[test]
fn unticking_a_missing_clock_port_clears_its_error_and_still_owes_the_stop() {
    struct Link(bool, Sender<Vec<u8>>);
    impl SyncPort for Link {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            if self.0 && bytes == [CLOCK] {
                return Err("send failed".into());
            }
            let _ = self.1.send(bytes.to_vec());
            Ok(at)
        }
    }
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let (wire, got) = channel();
    let back = Arc::new(AtomicBool::new(false));
    let listed = back.clone();
    let trouble = Arc::new(Mutex::new(None));
    let status = trouble.clone();
    let handle = std::thread::spawn(move || {
        let mut first = true;
        drive(view, Arc::new(Session::default()), rx, status, Arc::default(), move |_| {
            let failing = std::mem::take(&mut first);
            if failing || listed.load(Relaxed) { Ok((Link(failing, wire.clone()), None)) } else { Err("MIDI output DIN unavailable".into()) }
        })
    });
    let wait_for = |failed: bool| {
        let deadline = Instant::now() + Duration::from_secs(4);
        while trouble.lock().unwrap().is_some() != failed && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        trouble.lock().unwrap().is_some() == failed
    };
    tx.send(beats(vec![("DIN".into(), 0)], false)).unwrap();
    assert!(wait_for(true), "the failed send is reported");
    tx.send(beats(vec![], false)).unwrap();
    assert!(wait_for(false), "an unticked port is not reported");
    while got.try_recv().is_ok() {}
    back.store(true, Relaxed);
    assert_eq!(got.recv_timeout(Duration::from_secs(4)).unwrap(), [STOP]);
    drop(tx);
    handle.join().unwrap();
}

#[test]
fn review_unavailable_generation_never_encodes_another_sessions_tempo() {
    let now = Instant::now();
    let mut p = clock_port(0, false);
    let view = View::default();
    let s = Arc::new(Session::default());
    for generation in 1..=crate::sync_clock::MAX_REVISIONS as u64 + 1 {
        view.lock().unwrap().register(SessionRevision { generation, doc: s.clone(), remap: true }, true);
    }
    view.lock().unwrap().push(Presentation { generation: 1, ..block(now, 0., 480., Duration::ZERO) });
    let stats = Stats::default();
    p.poll("DIN", now, &s, &view, &stats, &mut vec![]);
    assert!(p.link.as_ref().unwrap().messages.is_empty());
    let next = now + Duration::from_millis(10);
    view.lock().unwrap().push(Presentation { generation: 9, pass: 2, ..block(next, 0., 480., Duration::ZERO) });
    p.poll("DIN", next, &s, &view, &stats, &mut vec![]);
    assert_eq!(p.link.unwrap().messages.iter().map(|(_, m)| m[0]).collect::<Vec<_>>(), [START, CLOCK]);
}

#[test]
fn a_failed_stop_on_route_removal_reports_and_reconnects() {
    struct FailStop {
        first: bool,
        tx: Sender<(bool, Vec<u8>)>,
    }
    impl SyncPort for FailStop {
        fn send_at(&mut self, _: Instant, msg: &[u8]) -> Result<Instant, String> {
            let _ = self.tx.send((self.first, msg.to_vec()));
            if self.first && msg == [STOP] {
                return Err("stop rejected".into());
            }
            Ok(Instant::now())
        }
    }
    let view = View::default();
    // Audio past the second the reconnect takes: a block that ran out keeps the clock quiet.
    view.lock().unwrap().push(block(Instant::now(), 0., 480_000., Duration::ZERO));
    let (tx, rx) = channel();
    let (sent, wire) = channel();
    let snapshot = Output::default();
    let stats = snapshot.stats.clone();
    let metrics = stats.clone();
    let trouble = snapshot.trouble.clone();
    let error = trouble.clone();
    let worker = std::thread::spawn(move || {
        let mut first = true;
        drive(view, Arc::new(Session::default()), rx, error, metrics, move |_| {
            Ok((FailStop { first: std::mem::take(&mut first), tx: sent.clone() }, None))
        })
    });
    tx.send(beats(vec![("DIN".into(), 0)], true)).unwrap();
    assert_eq!(wire.recv_timeout(Duration::from_secs(1)).unwrap().1, [START]);
    tx.send(Update::Encoder(Some(("DIN".into(), 0)), true, Box::new(Messages(vec![])))).unwrap();
    tx.send(beats(vec![], true)).unwrap();
    while wire.recv_timeout(Duration::from_secs(1)).unwrap().1 != [STOP] {}
    // The worker publishes the error later in the same pass that sent the Stop.
    let until = Instant::now() + Duration::from_secs(4);
    while trouble.lock().unwrap().is_none() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert_eq!(trouble.lock().unwrap().as_deref(), Some("DIN: stop rejected"));
    assert_eq!(snapshot.status().error.as_deref(), Some("DIN: stop rejected"));
    assert!(!stats.connected().contains("DIN"));
    assert_eq!(wire.recv_timeout(Duration::from_secs(3)).unwrap(), (false, vec![STOP]));
    drop(tx);
    worker.join().unwrap();
}

#[test]
fn tempo_change_relocates_when_the_new_map_becomes_audible() {
    let base = Instant::now();
    let lead = Duration::from_millis(50);
    let initial = Arc::new(Session::default());
    let mut slow = (*initial).clone();
    slow.tempo.set_tempo(0, 60.).unwrap();
    let slow = Arc::new(slow);
    let view = View::default();
    view.lock().unwrap().register(SessionRevision { generation: 1, doc: initial.clone(), remap: true }, true);
    let mut port = clock_port(0, true);
    let stats = Stats::default();
    let mut changes = Vec::new();
    let mut before = Vec::new();
    for ms in 0..=750 {
        let now = base + Duration::from_millis(ms);
        if ms == 500 {
            view.lock().unwrap().register(SessionRevision { generation: 2, doc: slow.clone(), remap: true }, true);
        }
        if ms % 10 == 0 {
            view.lock().unwrap().push(Presentation { generation: if ms >= 510 { 2 } else { 1 }, ..block(now, ms as f64 * 48., 480., lead) });
        }
        port.poll("DIN", now, if ms >= 500 { &slow } else { &initial }, &view, &stats, &mut Vec::new());
        for (_, msg) in port.link.as_mut().unwrap().messages.drain(..) {
            if msg == [STOP] {
                changes.push(ms);
            }
            if (500..560).contains(&ms) && msg == [CLOCK] {
                before.push(ms);
            }
        }
    }
    assert_eq!(before, [509, 530, 550]);
    assert_eq!(changes, [560]);
}

#[test]
fn connected_worker_accepts_control_and_shuts_down_while_a_future_message_is_pending() {
    struct Future(Option<Sender<()>>);
    impl SyncEncoder for Future {
        fn reset(&mut self) {}
        fn update(&mut self, _: Presentation, now: Instant, _: &Session, send: &mut dyn FnMut(Instant, &[u8])) -> Option<Instant> {
            if let Some(started) = self.0.take() {
                send(now + Duration::from_secs(2), &[0xf8]);
                started.send(()).unwrap();
            }
            None
        }
    }
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 480., Duration::ZERO));
    let (tx, rx) = channel();
    let (queued, ready) = channel();
    let (opened, devices) = channel();
    let worker = std::thread::spawn(move || {
        drive(view, Arc::new(Session::default()), rx, Default::default(), Arc::new(Stats::default()), |name| {
            let _ = opened.send(name.to_owned());
            Ok((FakePort::default(), None))
        });
    });
    tx.send(Update::Encoder(Some(("future".into(), 0)), false, Box::new(Future(Some(queued))))).unwrap();
    assert_eq!(devices.recv_timeout(Duration::from_secs(3)).unwrap(), "future");
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    std::thread::sleep(Duration::from_millis(225));
    let elapsed = Instant::now();
    tx.send(beats(vec![("controller".into(), 0)], false)).unwrap();
    // A worker that sleeps until the pending message is due (2 s after it was queued) misses
    // this bound; a loaded machine that schedules the thread late does not.
    let bound = Duration::from_secs(1);
    assert_eq!(devices.recv_timeout(bound).unwrap(), "controller");
    let control = elapsed.elapsed();
    std::thread::sleep(Duration::from_millis(225));
    let mut output = Output::default();
    let control_tx = WorkerSender { tx, worker: worker.thread().clone() };
    output.worker.replace((control_tx, worker));
    let shutdown = drop_within(output, bound);
    eprintln!("control={control:?} shutdown={shutdown:?}");
}

#[test]
fn review_a_stall_beyond_the_repayment_beat_relocates_to_the_current_position() {
    let t = Instant::now();
    let view = View::default();
    let s = Session::default();
    let mut p = clock_port(0, true);
    let stats = Stats::default();
    for ms in (0..=240).chain([1200]) {
        let now = t + Duration::from_millis(ms);
        if ms % 10 == 0 {
            view.lock().unwrap().push(Presentation {
                lead: (!(100..200).contains(&ms)).then_some(Duration::ZERO),
                ..block(now, ms as f64 * 48., 480., Duration::ZERO)
            });
        }
        p.link.as_mut().unwrap().messages.clear();
        p.poll("DIN", now, &s, &view, &stats, &mut vec![]);
    }
    assert_eq!(p.link.unwrap().messages.iter().map(|(_, m)| m[0]).collect::<Vec<_>>(), [STOP, 0xf2, CONTINUE]);
}

#[test]
fn recovered_clock_repays_missing_ticks_evenly_within_one_beat() {
    let base = Instant::now();
    let capture = |gap: std::ops::Range<u64>| {
        let view = View::default();
        let song = Session::new("clock recovery", soundcraft_time::SampleRate::HZ_48000);
        let mut port = clock_port(0, true);
        let stats = Stats::default();
        let mut pending = Vec::new();
        let mut ticks = Vec::new();
        let mut transport = Vec::new();
        for ms in 0..=1000 {
            let now = base + Duration::from_millis(ms);
            if ms % 10 == 0 {
                let lead = (!gap.contains(&ms)).then_some(Duration::ZERO);
                view.lock().unwrap().push(Presentation { lead, ..block(now, ms as f64 * 48., 480., Duration::ZERO) });
            }
            port.poll("desk", now, &song, &view, &stats, &mut pending);
            for (due, msg) in port.link.as_mut().unwrap().messages.drain(..) {
                if msg == [CLOCK] {
                    ticks.push((ms, due.duration_since(base).as_secs_f64() * 1000.));
                } else {
                    transport.push((ms, msg));
                }
            }
        }
        (ticks, transport)
    };
    let (reference, reference_transport) = capture(0..0);
    for gap in [100..200, 50..250] {
        let (ticks, transport) = capture(gap.clone());
        let beat_end = gap.end + 500;
        let recovered: Vec<_> = ticks.iter().copied().filter(|(ms, _)| (gap.end..beat_end).contains(ms)).collect();
        let intervals: Vec<_> = recovered.windows(2).map(|p| p[1].0 - p[0].0).collect();
        eprintln!(
            "gap={gap:?} first={:?} intervals_ms={intervals:?} count={}/{} recovery_ticks={}",
            recovered.first(),
            ticks.len(),
            reference.len(),
            recovered.len()
        );
        assert_eq!(transport, reference_transport);
        assert!(ticks.iter().all(|(ms, _)| !gap.contains(ms)));
        assert_eq!(ticks.len(), reference.len());
        assert_eq!(ticks.iter().filter(|(ms, _)| *ms < beat_end).count(), reference.iter().filter(|(ms, _)| *ms < beat_end).count());
        let first_live = reference.iter().find(|(ms, _)| *ms >= gap.end).unwrap();
        assert_eq!(recovered[0], *first_live);
        assert!(recovered.iter().all(|(ms, due)| (0.0..=1.001).contains(&(*ms as f64 - due))));
        assert!(intervals.iter().min().unwrap() > &1);
        assert!(intervals.iter().max().unwrap() - intervals.iter().min().unwrap() <= 1);
        let after = |rows: &[(u64, f64)]| rows.iter().copied().filter(|(ms, _)| *ms >= beat_end).collect::<Vec<_>>();
        assert_eq!(after(&ticks), after(&reference));
    }
}

#[test]
fn a_missed_timing_gap_invalidates_only_the_compensated_route_queue() {
    let base = Instant::now();
    let view = View::default();
    let song = Session::default();
    let stats = Stats::default();
    let mut port = clock_port(0, true);
    // The compensated route is offset by 10 ms (480 samples), so a recovered block reaches
    // it later than its own already-queued event falls due.
    for (index, (compensate, offset, delay)) in [(BEAT_CLOCK, (true, 480, 5)), (MTC, (false, 0, 20))] {
        let message = vec![if compensate { 0xf1 } else { 0xf8 }];
        port.routes[index] =
            Some(Route { map: None, offset, compensate, encoder: Box::new(Messages(vec![(Duration::from_millis(delay), message)])), ran_out: None });
    }
    view.lock().unwrap().push(block(base, 0., 480., Duration::ZERO));
    port.poll("desk", base, &song, &view, &stats, &mut vec![]);
    let offset_audible = base + Duration::from_millis(10);
    port.poll("desk", offset_audible, &song, &view, &stats, &mut vec![]);
    assert_eq!(port.future.len(), 2, "both routes queue their event before the gap");
    // Both callback publications land between two worker polls.
    let now = base + Duration::from_millis(20);
    let mut timeline = view.lock().unwrap();
    timeline.push(Presentation { lead: None, ..block(base + Duration::from_millis(12), 576., 480., Duration::ZERO) });
    timeline.push(block(now, 960., 480., Duration::ZERO));
    // The offset route's 0xf1 is due now, but the recovered block is not yet audible to it.
    let (audible, wake) = timeline.read(now, true, 480);
    assert!(audible.is_none());
    assert_eq!(wake, Some(now + Duration::from_millis(10)));
    drop(timeline);
    port.poll("desk", now, &song, &view, &stats, &mut vec![]);
    assert_eq!(port.link.unwrap().messages, [(now, vec![0xf8])]);
}

#[test]
fn a_stop_cancels_clock_repayment_and_a_new_pass_starts_normally() {
    let base = Instant::now();
    let view = View::default();
    let song = Session::new("stop during repayment", soundcraft_time::SampleRate::HZ_48000);
    let stats = Stats::default();
    let mut port = clock_port(0, true);
    let mut pending = Vec::new();
    let mut messages = Vec::new();
    for ms in 0..=410 {
        let now = base + Duration::from_millis(ms);
        if ms % 10 == 0 {
            let mut b = block(now, ms as f64 * 48., 480., Duration::ZERO);
            b.lead = (!(100..200).contains(&ms)).then_some(Duration::ZERO);
            if ms >= 300 {
                b.playing = ms >= 400;
                b.pass = if b.playing { 3 } else { 2 };
                b.sample = if b.playing { (ms - 400) as f64 * 48. } else { 14_400. };
                b.limit = b.sample + 480.;
            }
            view.lock().unwrap().push(b);
        }
        port.poll("desk", now, &song, &view, &stats, &mut pending);
        for (_, msg) in port.link.as_mut().unwrap().messages.drain(..) {
            if ms >= 300 {
                messages.push((ms, msg));
            }
        }
    }
    assert_eq!(messages, [(300, vec![STOP]), (400, vec![START]), (400, vec![CLOCK])]);
}

/// An encoder that holds a note: its Stop releases it, and it counts the deliveries the worker
/// confirms ([`SyncEncoder::delivered`]).
struct Holding(Arc<AtomicUsize>);
impl SyncEncoder for Holding {
    fn reset(&mut self) {}
    fn update(&mut self, _: Presentation, now: Instant, _: &Session, send: &mut dyn FnMut(Instant, &[u8])) -> Option<Instant> {
        send(now, &[0xb0, 123, 0]);
        None
    }
    fn stop(&mut self, send: &mut dyn FnMut(&[u8])) {
        send(&[0x80, 60, 0]);
    }
    fn delivered(&mut self) {
        self.0.fetch_add(1, Relaxed);
    }
}

#[test]
fn a_port_closed_because_its_label_moved_gets_the_notes_released_first() {
    /// A link to one native port (`.0`), on a wire that every link shares.
    struct Link(usize, Sender<(usize, Vec<u8>)>);
    impl SyncPort for Link {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            let _ = self.1.send((self.0, bytes.to_vec()));
            Ok(at)
        }
    }
    let (wire, got) = channel();
    let now = Instant::now();
    let mut p = Port {
        link: Some(Link(1, wire.clone())),
        retry: now,
        routes: [Some(Route { map: None, offset: 0, compensate: false, encoder: Box::new(Holding(Arc::default())), ran_out: None }), None, None],
        failure: None,
        future: Vec::new(),
        stop_pending: false,
        timing_epochs: [0; ROUTE_KINDS],
        waiting_for_timing: false,
        opened: true,
    };
    let mut open = |_: &str| Ok((Link(2, wire.clone()), None));
    // "DIN" is now bound to another port: the worker closes the link to port 1 and opens port 2.
    keep_open("DIN", &mut p, Some(&BTreeSet::new()), now, &Stats::default(), &mut open);
    assert_eq!(got.try_recv().ok(), Some((1, vec![0x80, 60, 0])), "the note is released where it sounds");
    assert_eq!(p.link.as_ref().map(|l| l.0), Some(2));
}

#[test]
fn the_encoders_hear_of_a_delivery_only_when_every_send_went_out() {
    struct Failing;
    impl SyncPort for Failing {
        fn send_at(&mut self, _: Instant, _: &[u8]) -> Result<Instant, String> {
            Err("gone".into())
        }
    }
    let now = Instant::now();
    let view = View::default();
    view.lock().unwrap().push(block(now, 0., 480., Duration::ZERO));
    let delivered = Arc::new(AtomicUsize::new(0));
    let mut port = active_port(0, false);
    port.routes[0].as_mut().unwrap().encoder = Box::new(Holding(delivered.clone()));
    port.poll("DIN", now, &Session::default(), &view, &Stats::default(), &mut Vec::new());
    assert_eq!(delivered.load(Relaxed), 1);
    let mut failing = Port {
        link: Some(Failing),
        retry: now,
        routes: [Some(Route { map: None, offset: 0, compensate: false, encoder: Box::new(Holding(delivered.clone())), ran_out: None }), None, None],
        failure: None,
        future: Vec::new(),
        stop_pending: false,
        timing_epochs: [0; ROUTE_KINDS],
        waiting_for_timing: false,
        opened: true,
    };
    failing.poll("DIN", now, &Session::default(), &view, &Stats::default(), &mut Vec::new());
    assert_eq!(delivered.load(Relaxed), 1, "a failed send confirms nothing");
}

/// After the audio device is gone, press Stop and then do `next` at once: the note that sounds ends.
fn assert_stop_ends_the_note(next: impl FnOnce(&Output)) {
    use soundcraft_model::{ChannelFormat, Clip, MidiOutput, TrackKind};
    struct Wire(Sender<Vec<u8>>);
    impl SyncPort for Wire {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            let _ = self.0.send(bytes.to_vec());
            Ok(at)
        }
    }
    let mut s = Session::new("t", soundcraft_time::SampleRate::HZ_48000);
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 9600 };
    let seq = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "m", 0, 480_000, seq));
    MidiOutput::store(&mut s.edit, t, Some(MidiOutput { device: "DIN", channel: 0 }));
    let mut output = Output::default();
    let ((tx, rx), (wire, sent)) = (channel(), channel());
    let (view, stats) = (output.view.clone(), output.stats.clone());
    let worker = std::thread::spawn(move || {
        drive(view, Arc::new(s), rx, Default::default(), stats, move |_| Ok((Wire(wire.clone()), None)));
    });
    let sender = WorkerSender { tx, worker: worker.thread().clone() };
    output.worker.replace((sender, worker));
    output.set_routes(RouteKind::Notes, vec![("DIN".into(), 0)], false, crate::track_midi::TrackMidi::boxed);
    output.view.lock().unwrap().push(block(Instant::now(), 0., 480., Duration::ZERO));
    let wait = Duration::from_secs(4);
    while sent.recv_timeout(wait).expect("the note starts") != [0x90, 60, 100] {}
    // No callback runs any more, so no stopped block follows this Stop.
    let (audio, _callback) = channel();
    output.send_transport(true, || audio.send(Cmd::Stop).is_ok());
    next(&output);
    while sent.recv_timeout(wait).expect("the note still sounds 4 s after Stop") != [0x80, 60, 0] {}
}

#[test]
fn a_stop_after_the_audio_device_is_gone_ends_the_sounding_note() {
    assert_stop_ends_the_note(|_| {});
}

#[test]
fn a_locate_right_after_the_stop_does_not_leave_the_note_sounding() {
    assert_stop_ends_the_note(|output| output.send_transport(false, || true));
}

/// After the audio device is gone, press Stop and then do `next` at once: the clocked device gets its Stop.
fn assert_stop_reaches_the_clocked_device(next: impl FnOnce(&Output)) {
    struct Wire(Sender<Vec<u8>>);
    impl SyncPort for Wire {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            let _ = self.0.send(bytes.to_vec());
            Ok(at)
        }
    }
    let s = Session::new("t", soundcraft_time::SampleRate::HZ_48000);
    let mut output = Output::default();
    let ((tx, rx), (wire, sent)) = (channel(), channel());
    let (view, stats) = (output.view.clone(), output.stats.clone());
    let worker = std::thread::spawn(move || {
        drive(view, Arc::new(s), rx, Default::default(), stats, move |_| Ok((Wire(wire.clone()), None)));
    });
    let sender = WorkerSender { tx, worker: worker.thread().clone() };
    output.worker.replace((sender, worker));
    output.set_routes(RouteKind::BeatClock, vec![("DIN".into(), 0)], false, cursor);
    output.view.lock().unwrap().push(block(Instant::now(), 0., 480., Duration::ZERO));
    let wait = Duration::from_secs(4);
    while sent.recv_timeout(wait).expect("the clock starts") != [START] {}
    // No callback runs any more, so no stopped block follows this Stop.
    let (audio, _callback) = channel();
    output.send_transport(true, || audio.send(Cmd::Stop).is_ok());
    next(&output);
    while sent.recv_timeout(wait).expect("no MIDI Stop within 4 s of Stop") != [STOP] {}
    let after = sent.recv_timeout(Duration::from_millis(300));
    assert!(after.is_err(), "{after:?} after the Stop");
}

#[test]
fn a_stop_after_the_audio_device_is_gone_reaches_the_clocked_device() {
    assert_stop_reaches_the_clocked_device(|_| {});
}

#[test]
fn a_locate_right_after_the_stop_still_stops_the_clocked_device() {
    assert_stop_reaches_the_clocked_device(|output| output.send_transport(false, || true));
}

/// A connection that tells when it is dropped (closed).
struct Tracked(String, Sender<String>);
impl SyncPort for Tracked {
    fn send_at(&mut self, at: Instant, _: &[u8]) -> Result<Instant, String> {
        Ok(at)
    }
}
impl Drop for Tracked {
    fn drop(&mut self) {
        let _ = self.1.send(self.0.clone());
    }
}

/// An [`ports::Opener`] whose opens of the labels in `gated` wait for a message on the returned
/// sender, one per open, and which counts every open.
fn gated_opener(gated: &'static [&'static str], fail: bool) -> (ports::Opener<Tracked>, Sender<()>, Receiver<String>, Arc<AtomicUsize>) {
    let (closed_tx, closed) = channel();
    let (release, gate) = channel::<()>();
    let gate = Mutex::new(gate);
    let opens = Arc::new(AtomicUsize::new(0));
    let counted = opens.clone();
    let opener = ports::Opener::new(move |label: &str| {
        counted.fetch_add(1, Relaxed);
        if gated.contains(&label) {
            let _ = gate.lock().unwrap().recv();
        }
        if fail {
            return Err(format!("MIDI output {label}: refused"));
        }
        Ok((Tracked(label.to_owned(), closed_tx.clone()), None))
    });
    (opener, release, closed, opens)
}

fn start_worker(opener: ports::Opener<Tracked>) -> (Sender<Update>, std::thread::JoinHandle<()>, Arc<Stats>) {
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let stats = Arc::<Stats>::default();
    let worker_stats = stats.clone();
    let handle = std::thread::spawn(move || drive_ports(view, Arc::new(Session::default()), rx, Arc::default(), worker_stats, opener));
    (tx, handle, stats)
}

fn stop_worker(tx: Sender<Update>, handle: std::thread::JoinHandle<()>) {
    drop(tx);
    handle.thread().unpark();
    handle.join().unwrap();
}

/// Wait until the worker has opened `label`.
fn wait_connected(stats: &Stats, label: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if stats.connected().contains(label) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// A port whose route is removed while it is being opened is closed as soon as the open
/// completes, not held until some other port opens: a port that takes one client at a time is
/// then free for other programs.
#[test]
fn a_port_whose_route_is_removed_while_it_opens_is_closed_once_the_open_completes() {
    let (opener, release, closed, opens) = gated_opener(&["A"], false);
    let (tx, handle, stats) = start_worker(opener);
    tx.send(routes(&[("A", 0)], false)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while opens.load(Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(opens.load(Relaxed), 1, "the open has started");
    tx.send(routes(&[], false)).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    release.send(()).unwrap();
    let at = Instant::now();
    assert_eq!(closed.recv_timeout(Duration::from_secs(2)).ok().as_deref(), Some("A"), "the connection nobody asks for any more is closed");
    assert!(at.elapsed() < Duration::from_millis(500), "and closed promptly: {:?}", at.elapsed());
    assert!(!stats.connected().contains("A"), "it was never taken as connected");
    stop_worker(tx, handle);
}

/// Removed and routed again before the open completes: the one open in flight is taken, not
/// closed, and the port is not opened a second time.
#[test]
fn a_route_removed_and_added_again_while_its_port_opens_takes_that_open() {
    let (opener, release, closed, opens) = gated_opener(&["A"], false);
    let (tx, handle, stats) = start_worker(opener);
    tx.send(routes(&[("A", 0)], false)).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    tx.send(routes(&[], false)).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    tx.send(routes(&[("A", 0)], false)).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    release.send(()).unwrap();
    assert!(wait_connected(&stats, "A"), "the port opens for the route that came back");
    assert!(closed.recv_timeout(Duration::from_millis(300)).is_err(), "and its connection stays open");
    assert_eq!(opens.load(Relaxed), 1, "with one open only");
    stop_worker(tx, handle);
    assert_eq!(closed.recv_timeout(Duration::from_secs(1)).ok().as_deref(), Some("A"), "closed when the worker ends");
}

/// Two ports open at once and one loses its route: only that one is closed; the other opens.
#[test]
fn removing_one_of_two_opening_ports_closes_only_that_one() {
    let (opener, release, closed, _) = gated_opener(&["A", "B"], false);
    let (tx, handle, stats) = start_worker(opener);
    tx.send(routes(&[("A", 0), ("B", 0)], false)).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    tx.send(routes(&[("B", 0)], false)).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    release.send(()).unwrap();
    release.send(()).unwrap();
    assert_eq!(closed.recv_timeout(Duration::from_secs(2)).ok().as_deref(), Some("A"), "A, no longer routed, is closed");
    assert!(wait_connected(&stats, "B"), "B opens");
    assert!(!stats.connected().contains("A"));
    assert!(closed.recv_timeout(Duration::from_millis(300)).is_err(), "and B stays open");
    stop_worker(tx, handle);
}

/// An open that fails after its route went away leaves nothing behind: routing the port again
/// opens it again.
#[test]
fn a_failed_open_for_a_removed_route_is_dropped_and_a_new_route_opens_again() {
    let (opener, release, _, opens) = gated_opener(&["A"], true);
    let (tx, handle, _) = start_worker(opener);
    tx.send(routes(&[("A", 0)], false)).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    tx.send(routes(&[], false)).unwrap();
    release.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    tx.send(routes(&[("A", 0)], false)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while opens.load(Relaxed) < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(opens.load(Relaxed), 2, "the new route asks for a new open");
    release.send(()).unwrap();
    stop_worker(tx, handle);
}

/// An open that never completes, for a route that went away, holds up neither the other ports
/// nor the worker's shutdown.
#[test]
fn an_open_that_never_completes_holds_up_neither_other_ports_nor_shutdown() {
    let (opener, _release, _, _) = gated_opener(&["A"], false);
    let (tx, handle, stats) = start_worker(opener);
    tx.send(routes(&[("A", 0)], false)).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    tx.send(routes(&[("B", 0)], false)).unwrap();
    assert!(wait_connected(&stats, "B"), "B opens while A's open hangs");
    let at = Instant::now();
    stop_worker(tx, handle);
    assert!(at.elapsed() < Duration::from_secs(1), "and the worker ends: {:?}", at.elapsed());
}

/// By hand, on a real port: `SC_REAP_PORT=<part of an output port's name>`; without it a virtual
/// destination made by this test is used (not on Windows). A route removed while its port
/// opens: once the open completes, the connection is closed and another client opens the port.
#[test]
#[ignore = "opens a real MIDI port"]
fn hardware_a_real_port_opened_for_a_removed_route_is_free_again() {
    struct Real(MidiOutputConnection, Sender<String>);
    impl SyncPort for Real {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            self.0.send_at(at, bytes)
        }
    }
    impl Drop for Real {
        fn drop(&mut self) {
            let _ = self.1.send("closed".to_owned());
        }
    }
    fn connect(client: &str, part: &str) -> Result<MidiOutputConnection, String> {
        let midi = midir::MidiOutput::new(client).map_err(|e| e.to_string())?;
        let port = midi
            .ports()
            .into_iter()
            .find(|p| midi.port_name(p).is_ok_and(|n| n.contains(part)))
            .ok_or_else(|| format!("no output port named like {part}"))?;
        midi.connect(&port, client).map_err(|e| e.to_string())
    }
    let (got_tx, got) = channel::<Vec<u8>>();
    #[cfg(not(unix))]
    drop(got_tx);
    #[cfg(unix)]
    let virtual_in = std::env::var("SC_REAP_PORT").is_err().then(|| {
        use midir::os::unix::VirtualInput;
        let input = midir::MidiInput::new("SoundCraft reap test in").unwrap();
        input.create_virtual("SCReapTest", move |_, bytes, _| drop(got_tx.send(bytes.to_vec())), ()).unwrap()
    });
    let part = std::env::var("SC_REAP_PORT").unwrap_or_else(|_| "SCReapTest".to_owned());
    // Whether the port takes one client at a time: then a connection left open blocks others.
    let exclusive = {
        let first = connect("SoundCraft reap probe 1", &part).expect("the port opens");
        let second = connect("SoundCraft reap probe 2", &part);
        drop(first);
        second.is_err()
    };
    eprintln!("port {part}: takes one client at a time: {exclusive}");
    let (closed_tx, closed) = channel();
    let (release, gate) = channel::<()>();
    let gate = Mutex::new(gate);
    let (started_tx, started) = channel();
    let opened_part = part.clone();
    let opener = ports::Opener::new(move |label: &str| {
        let _ = started_tx.send(());
        let _ = gate.lock().unwrap().recv();
        connect("SoundCraft reap test", &opened_part).map(|c| (Real(c, closed_tx.clone()), None)).map_err(|e| format!("MIDI output {label}: {e}"))
    });
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let handle = std::thread::spawn(move || drive_ports(view, Arc::new(Session::default()), rx, Arc::default(), Arc::default(), opener));
    tx.send(routes(&[("REAP", 0)], false)).unwrap();
    started.recv_timeout(Duration::from_secs(3)).expect("the open started");
    tx.send(routes(&[], false)).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    release.send(()).unwrap();
    let at = Instant::now();
    assert!(closed.recv_timeout(Duration::from_secs(2)).is_ok(), "the connection for the removed route is closed");
    eprintln!("closed {:?} after the open was let go (includes the open itself)", at.elapsed());
    let mut other = connect("SoundCraft reap other client", &part).expect("another client opens the port");
    other.send(&[0x90, 60, 100]).unwrap();
    other.send(&[0x80, 60, 0]).unwrap();
    #[cfg(unix)]
    if virtual_in.is_some() {
        assert_eq!(got.recv_timeout(Duration::from_secs(2)).ok(), Some(vec![0x90, 60, 100]), "and plays through it");
    }
    let _ = &got;
    eprintln!("another client opened {part} and sent a note");
    drop(tx);
    handle.thread().unpark();
    handle.join().unwrap();
}

/// The audio device goes away during a long note, the way a real unplug reports it: the
/// callback stops publishing and its thread ends, dropping the command receiver (cpal's WASAPI
/// thread after a device error), and the app has not seen the failure yet (`watch_output` sees
/// a device that stopped asking for audio only after 2 s, and a lost one on its next UI pass).
/// The worker ends the note on its own: Note-Off, then sustain up, All Notes Off and All Sound
/// Off on every channel, well within a second and a half.
#[test]
fn the_note_ends_when_the_audio_stops_coming_before_the_app_sees_the_failure() {
    use soundcraft_model::{ChannelFormat, Clip, MidiOutput, TrackKind};
    struct Wire(Sender<(Instant, Vec<u8>)>);
    impl SyncPort for Wire {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            let _ = self.0.send((Instant::now(), bytes.to_vec()));
            Ok(at)
        }
    }
    let mut s = Session::new("t", soundcraft_time::SampleRate::HZ_48000);
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480_000 };
    let seq = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "m", 0, 480_000, seq));
    MidiOutput::store(&mut s.edit, t, Some(MidiOutput { device: "DIN", channel: 0 }));
    let mut output = Output::default();
    let ((tx, rx), (wire, sent)) = (channel(), channel());
    let (view, stats) = (output.view.clone(), output.stats.clone());
    let worker = std::thread::spawn(move || {
        drive(view, Arc::new(s), rx, Default::default(), stats, move |_| Ok((Wire(wire.clone()), None)));
    });
    let sender = WorkerSender { tx, worker: worker.thread().clone() };
    output.worker.replace((sender, worker));
    // Compensated, as on WASAPI with a reported output latency.
    output.set_routes(RouteKind::Notes, vec![("DIN".into(), 0)], true, crate::track_midi::TrackMidi::boxed);
    // The callback: a 10 ms buffer every 10 ms, heard 10 ms after it is rendered, for 300 ms;
    // then the device is gone and its thread ends with its command receiver.
    let (audio, commands) = channel::<Cmd>();
    let feed = output.view.clone();
    let callback = std::thread::spawn(move || {
        let start = Instant::now();
        for i in 0..30u32 {
            let at = start + Duration::from_millis(10) * i;
            sleep_until(at);
            feed.lock().unwrap().push(block(at, 480. * f64::from(i), 480., Duration::from_millis(10)));
        }
        drop(commands);
    });
    let wait = Duration::from_secs(4);
    while sent.recv_timeout(wait).expect("the note starts").1 != [0x90, 60, 100] {}
    callback.join().unwrap();
    let gone = Instant::now();
    // The Stop the transport gets once the failure is seen goes nowhere: no callback runs.
    output.send_transport(true, || audio.send(Cmd::Stop).is_ok());
    let mut got = Vec::new();
    while let Ok((at, m)) = sent.recv_timeout(Duration::from_millis(1500).saturating_sub(gone.elapsed())) {
        assert!(at.duration_since(gone) < Duration::from_millis(1500));
        got.push(m);
    }
    let off = got.iter().position(|m| m[..] == [0x80, 60, 0]).expect("a Note-Off for the sounding note within 1.5 s");
    for channel in 0..16u8 {
        for controller in [64, 123, 120] {
            let at = got.iter().position(|m| m[..] == [0xb0 | channel, controller, 0]);
            assert!(at.is_some_and(|at| at > off), "controller {controller} 0 on channel {} after the Note-Off: {got:02x?}", channel + 1);
        }
    }
    assert!(!got.iter().any(|m| m[0] & 0xf0 == 0x90 && m[2] > 0), "no note starts again on the stale timeline: {got:02x?}");
    // A callback that comes back (here from the start again) plays on from its block.
    output.view.lock().unwrap().push(Presentation { pass: 2, ..block(Instant::now(), 0., 960., Duration::ZERO) });
    while sent.recv_timeout(Duration::from_millis(500)).expect("the worker wakes for the new block").1 != [0x90, 60, 100] {}
    drop(output);
}

/// A locate behind the loop end while the loop plays: the audio goes on from the loop start, and so
/// does what the MIDI outputs are told, from the first callback after it.
#[test]
fn a_locate_behind_the_loop_end_is_presented_at_the_loop_start() {
    use crate::sync_clock::{DeviceTiming, Publisher, View};
    let (_, mut state, tx, _) = crate::tests::spike_session(0);
    let view = View::default();
    tx.send(crate::Cmd::Clock(Some(Publisher::new(view.clone(), Arc::default())))).unwrap();
    tx.send(crate::Cmd::Play { id: 0, from: 0, end: None, looped: Some(soundcraft_time::Range::new(0, 9_600)) }).unwrap();
    let start = Instant::now();
    let frames = 256;
    state.device_timing = Some(DeviceTiming::new(start, Some(Duration::ZERO), 0));
    state.fill(&mut vec![0.0; 2 * frames], 2);
    // Ten loop lengths and a bit behind the end: a position that wraps to the middle of the loop.
    tx.send(crate::Cmd::Locate(100_000)).unwrap();
    state.device_timing = Some(DeviceTiming::new(start, Some(Duration::ZERO), frames));
    state.fill(&mut vec![0.0; 2 * frames], 2);
    let at = start + Duration::from_secs_f64((frames as f64 + 0.5) / 48_000.0);
    let block = view.lock().unwrap().read(at, true, 0).0.unwrap().current(at);
    let sample = block.sample_heard_at(at);
    assert!((0.0..frames as f64).contains(&sample), "presented at {sample}, not at the loop start");
}
