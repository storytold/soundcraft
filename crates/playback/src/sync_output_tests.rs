use super::*;
use crate::sync_clock::{DeviceTiming, Presentation};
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
        routes: [Some(Route { map: None, offset, compensate, encoder: Box::<Pulse>::default(), ran_out: None })],
        failure: None,
        future: Vec::new(),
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
    let deadline = Instant::now() + Duration::from_millis(700);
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
    let shutdown = drop_within(output, Duration::from_millis(100));
    assert!(shutdown < Duration::from_millis(100), "Output::drop took {shutdown:?}");
}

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
        routes: [Some(Route { map: None, offset: 0, compensate: false, encoder: Box::new(Holding(Arc::default())), ran_out: None })],
        failure: None,
        future: Vec::new(),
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
        routes: [Some(Route { map: None, offset: 0, compensate: false, encoder: Box::new(Holding(delivered.clone())), ran_out: None })],
        failure: None,
        future: Vec::new(),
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

/// On Windows the MIDI inputs close every MIDI output connection while they open again (#1890):
/// a held worker closes its ports at once, ending what they hold, opens none while held, and
/// opens them again, with a reset, when the hold is let go of.
#[test]
fn a_held_worker_closes_its_ports_until_the_hold_is_let_go_of() {
    let _late = settled_late_tests();
    struct Link(Sender<(usize, Vec<u8>)>, usize, Arc<AtomicUsize>);
    impl SyncPort for Link {
        fn send_at(&mut self, at: Instant, bytes: &[u8]) -> Result<Instant, String> {
            let _ = self.0.send((self.1, bytes.to_vec()));
            Ok(at)
        }
    }
    impl Drop for Link {
        fn drop(&mut self) {
            self.2.fetch_add(1, Relaxed);
        }
    }
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let (wire, got) = channel();
    let (opens, closes) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let stats = Arc::new(Stats::default());
    let handle = {
        let (view, stats, opens, closes) = (view.clone(), stats.clone(), opens.clone(), closes.clone());
        std::thread::spawn(move || {
            drive(view, Arc::new(Session::default()), rx, Default::default(), stats, move |_| {
                let n = opens.fetch_add(1, Relaxed) + 1;
                Ok((Link(wire.clone(), n, closes.clone()), None))
            })
        })
    };
    let worker = WorkerSender { tx, worker: handle.thread().clone() };
    worker.send(routes(&[("VOUT", 0)], false)).unwrap();
    let wait = Duration::from_secs(4);
    let on = |n: usize| loop {
        let (link, _) = got.recv_timeout(wait).expect("a message");
        if link == n {
            break;
        }
    };
    on(1);
    let workers = list_of(vec![worker.clone()]);
    let (held, all) = hold(workers, Duration::from_secs(2));
    assert!(all, "the worker said its ports are closed");
    assert_eq!(held.workers(), 1);
    assert_eq!(closes.load(Relaxed), 1, "VOUT's connection is closed before the hold returns");
    assert!(!stats.connected().contains("VOUT"));
    // Nothing is opened while held, though the port's retry comes round, and the worker waits
    // for the release rather than spinning.
    let turns = stats.iterations.load(Relaxed);
    std::thread::sleep(Duration::from_millis(1300));
    assert_eq!(opens.load(Relaxed), 1);
    let spun = stats.iterations.load(Relaxed) - turns;
    assert!(spun < 50, "the held worker turned {spun} times in 1.3 s");
    while got.try_recv().is_ok() {}
    drop(held);
    // Opened again: its reset encoder starts the pass from the top.
    loop {
        let (link, bytes) = got.recv_timeout(wait).expect("a message on the new connection");
        if link == 2 {
            assert_eq!(bytes, tick(0).to_vec());
            break;
        }
    }
    assert!(stats.connected().contains("VOUT"));
    // A worker that went away is dropped from the list, and the hold still returns.
    let (dead_tx, _) = channel::<Update>();
    lock(workers).register(WorkerSender { tx: dead_tx, worker: std::thread::current() });
    let (held, _) = hold(workers, Duration::from_millis(50));
    assert_eq!(lock(workers).list.len(), 1, "the worker whose channel is closed is forgotten");
    drop(held);
    drop(worker);
    lock(workers).forget(handle.thread().id());
    handle.thread().unpark();
}

/// A list of workers of its own for a test, as `hold` takes one that lives for the process.
fn list_of(workers: Vec<WorkerSender>) -> &'static Mutex<Workers> {
    let list = Box::leak(Box::new(Mutex::new(Workers::new())));
    for w in workers {
        lock(list).register(w);
    }
    list
}

/// An `Output` dropped while a hold is under way (on the MIDI thread) ends its worker at once:
/// the hold keeps no sender of its own. And a worker started during the hold is held too.
#[test]
fn a_hold_neither_keeps_a_dropped_worker_alive_nor_misses_a_new_one() {
    let _late = settled_late_tests();
    let start = |label: &'static str| {
        let (tx, rx) = channel();
        let (wire, got) = channel::<&'static str>();
        let handle = std::thread::spawn(move || {
            drive(View::default(), Arc::new(Session::default()), rx, Default::default(), Arc::default(), move |_| {
                let _ = wire.send(label);
                Ok((FakePort::default(), None))
            })
        });
        let worker = WorkerSender { tx, worker: handle.thread().clone() };
        worker.send(routes(&[(label, 0)], false)).unwrap();
        assert_eq!(got.recv_timeout(Duration::from_secs(2)), Ok(label), "{label} is open");
        (worker, handle, got)
    };
    let (old, old_handle, _) = start("A");
    let workers = list_of(vec![old.clone()]);
    let (held, all) = hold(workers, Duration::from_secs(2));
    assert!(all);
    // The UI drops A's `Output` meanwhile: it forgets the worker and joins it.
    lock(workers).forget(old_handle.thread().id());
    drop(old);
    let (joined, done) = channel();
    std::thread::spawn(move || {
        let _ = old_handle.join();
        let _ = joined.send(());
    });
    assert_eq!(done.recv_timeout(Duration::from_secs(2)), Ok(()), "A's worker ended while the hold is under way");
    // B's `Output` starts its worker during the hold: B's port is not opened until the release.
    let (tx, rx) = channel();
    let (wire, got) = channel::<&'static str>();
    let handle = std::thread::spawn(move || {
        drive(View::default(), Arc::new(Session::default()), rx, Default::default(), Arc::default(), move |_| {
            let _ = wire.send("B");
            Ok((FakePort::default(), None))
        })
    });
    let b = WorkerSender { tx, worker: handle.thread().clone() };
    lock(workers).register(b.clone());
    b.send(routes(&[("B", 0)], false)).unwrap();
    assert!(got.recv_timeout(Duration::from_millis(300)).is_err(), "B waits for the release");
    drop(held);
    assert_eq!(got.recv_timeout(Duration::from_secs(2)), Ok("B"), "opened once let go of");
    lock(workers).forget(handle.thread().id());
    drop(b);
    handle.thread().unpark();
    let _ = handle.join();
}

/// A hold that comes while a port is being opened on an opener thread (its handle may be open
/// already) is answered only once that open has ended and its connection is closed; the port
/// opens again after the release.
#[test]
fn a_hold_waits_for_a_port_being_opened_and_closes_what_it_opened() {
    let _late = settled_late_tests();
    struct Link(Arc<AtomicUsize>);
    impl SyncPort for Link {
        fn send_at(&mut self, at: Instant, _: &[u8]) -> Result<Instant, String> {
            Ok(at)
        }
    }
    impl Drop for Link {
        fn drop(&mut self) {
            self.0.fetch_add(1, Relaxed);
        }
    }
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let (release, gate) = channel::<()>();
    let gate = Mutex::new(gate);
    let (opens, closes) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let opener = {
        let (opens, closes) = (opens.clone(), closes.clone());
        ports::Opener::new(move |_: &str| {
            // The first open is slow: the hold comes while it is under way.
            if opens.fetch_add(1, Relaxed) == 0 {
                let _ = gate.lock().unwrap().recv();
            }
            Ok((Link(closes.clone()), None))
        })
    };
    let stats = Arc::new(Stats::default());
    let handle = {
        let stats = stats.clone();
        std::thread::spawn(move || drive_ports(view, Arc::new(Session::default()), rx, Arc::default(), stats, opener))
    };
    let worker = WorkerSender { tx, worker: handle.thread().clone() };
    worker.send(routes(&[("VOUT", 0)], false)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while opens.load(Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(opens.load(Relaxed), 1, "VOUT is being opened");
    let workers = list_of(vec![worker.clone()]);
    let (held, all) = hold(workers, Duration::from_millis(300));
    assert!(!all, "not answered while the open is under way");
    drop(held);
    // Held again, and the open ends meanwhile: the answer comes once its connection is closed.
    let (opened, answered) = channel();
    let waiter = std::thread::spawn(move || {
        let (held, all) = hold(workers, Duration::from_secs(3));
        let _ = opened.send(all);
        held
    });
    std::thread::sleep(Duration::from_millis(100));
    release.send(()).unwrap();
    assert_eq!(answered.recv_timeout(Duration::from_secs(4)), Ok(true));
    assert_eq!(closes.load(Relaxed), 1, "what the slow open opened is closed, not taken");
    assert!(!stats.connected().contains("VOUT"));
    // Let go of: VOUT is opened again.
    drop(waiter.join().unwrap());
    let deadline = Instant::now() + Duration::from_secs(4);
    while !stats.connected().contains("VOUT") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(stats.connected().contains("VOUT"));
    assert_eq!(opens.load(Relaxed), 2);
    drop(worker);
    handle.thread().unpark();
}

/// A hold that runs out while a port is being opened (the inputs stopped waiting): the worker
/// stays held until that open has ended, closes what it opened instead of taking it, says that
/// it settled late (so the inputs open again), and only then opens the port afresh.
#[test]
fn a_hold_that_ran_out_closes_the_late_open_and_says_so() {
    struct Link(Arc<AtomicUsize>);
    impl SyncPort for Link {
        fn send_at(&mut self, at: Instant, _: &[u8]) -> Result<Instant, String> {
            Ok(at)
        }
    }
    impl Drop for Link {
        fn drop(&mut self) {
            self.0.fetch_add(1, Relaxed);
        }
    }
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let (release, gate) = channel::<()>();
    let gate = Mutex::new(gate);
    let (opens, closes) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let opener = {
        let (opens, closes) = (opens.clone(), closes.clone());
        ports::Opener::new(move |_: &str| {
            if opens.fetch_add(1, Relaxed) == 0 {
                let _ = gate.lock().unwrap().recv();
            }
            Ok((Link(closes.clone()), None))
        })
    };
    let stats = Arc::new(Stats::default());
    let handle = {
        let stats = stats.clone();
        std::thread::spawn(move || drive_ports(view, Arc::new(Session::default()), rx, Arc::default(), stats, opener))
    };
    let worker = WorkerSender { tx, worker: handle.thread().clone() };
    worker.send(routes(&[("VOUT", 0)], false)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while opens.load(Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    let workers = list_of(vec![worker.clone()]);
    let _late = settled_late_tests();
    let _ = outputs_settled_late();
    let (held, all) = hold(workers, Duration::from_millis(100));
    assert!(!all, "the open is under way");
    // The inputs stop waiting and let go; the open ends after that.
    drop(held);
    std::thread::sleep(Duration::from_millis(100));
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    while closes.load(Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(closes.load(Relaxed), 1, "the late open's connection was closed, not taken");
    std::thread::sleep(Duration::from_millis(50));
    assert!(outputs_settled_late(), "the inputs are told to open again");
    // Still held: VOUT is not opened before the inputs' own hold has come and gone, so a slow
    // open does not race them again.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(opens.load(Relaxed), 1);
    // A hold comes while nothing is being opened, and has a second one queued behind it before
    // the first is let go of: VOUT opens only after the last release.
    let (first, all) = hold(workers, Duration::from_secs(2));
    assert!(all, "answered at once: nothing is being opened");
    drop(first);
    let deadline = Instant::now() + Duration::from_secs(4);
    while !stats.connected().contains("VOUT") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(opens.load(Relaxed), 2, "VOUT opened afresh after the inputs' hold");
    assert!(stats.connected().contains("VOUT"));
    lock(workers).forget(handle.thread().id());
    drop(worker);
    handle.thread().unpark();
}

/// Tests that hold workers (which may set what [`outputs_settled_late`] reads, for the process)
/// one at a time.
fn settled_late_tests() -> std::sync::MutexGuard<'static, ()> {
    static LATE: Mutex<()> = Mutex::new(());
    LATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A link that counts its closes, and a worker opening VOUT through an opener whose first open
/// waits for the returned sender. Returns once that open is under way.
fn worker_with_a_slow_open() -> (WorkerSender, std::thread::JoinHandle<()>, Sender<()>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    struct Link(Arc<AtomicUsize>);
    impl SyncPort for Link {
        fn send_at(&mut self, at: Instant, _: &[u8]) -> Result<Instant, String> {
            Ok(at)
        }
    }
    impl Drop for Link {
        fn drop(&mut self) {
            self.0.fetch_add(1, Relaxed);
        }
    }
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let (release, gate) = channel::<()>();
    let gate = Mutex::new(gate);
    let (opens, closes) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let opener = {
        let (opens, closes) = (opens.clone(), closes.clone());
        ports::Opener::new(move |_: &str| {
            if opens.fetch_add(1, Relaxed) == 0 {
                let _ = gate.lock().unwrap().recv();
            }
            Ok((Link(closes.clone()), None))
        })
    };
    let handle = std::thread::spawn(move || drive_ports(view, Arc::new(Session::default()), rx, Arc::default(), Arc::default(), opener));
    let worker = WorkerSender { tx, worker: handle.thread().clone() };
    worker.send(routes(&[("VOUT", 0)], false)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while opens.load(Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(opens.load(Relaxed), 1, "VOUT is being opened");
    (worker, handle, release, opens, closes)
}

/// The `Output` of `worker` is dropped: its worker ends without waiting for an open under way.
fn drop_output(workers: &Mutex<Workers>, worker: WorkerSender, handle: std::thread::JoinHandle<()>) {
    lock(workers).forget(handle.thread().id());
    drop(worker);
    handle.thread().unpark();
    let (ended, end) = channel();
    std::thread::spawn(move || {
        let _ = handle.join();
        let _ = ended.send(());
    });
    assert!(end.recv_timeout(Duration::from_secs(2)).is_ok(), "the worker ends without waiting for the open");
}

/// An `Output` dropped while a hold waits for its port being opened: the hold is answered once
/// that open has ended and its connection is closed, not when the worker ends.
#[test]
fn a_hold_waiting_for_an_open_of_a_dropped_output_is_answered_once_that_open_has_closed() {
    let _late = settled_late_tests();
    let (worker, handle, release, _, closes) = worker_with_a_slow_open();
    let workers = list_of(vec![worker.clone()]);
    let (answered, answer) = channel();
    let waiter = std::thread::spawn(move || {
        let (held, all) = hold(workers, Duration::from_secs(4));
        let _ = answered.send(all);
        held
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while lock(workers).holds == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    drop_output(workers, worker, handle);
    assert!(answer.recv_timeout(Duration::from_millis(200)).is_err(), "not answered while the open is under way");
    release.send(()).unwrap();
    assert_eq!(answer.recv_timeout(Duration::from_secs(4)), Ok(true), "answered once the open has closed");
    assert_eq!(closes.load(Relaxed), 1, "what the open opened is closed");
    drop(waiter.join().unwrap());
}

/// An `Output` dropped after a hold stopped waiting for its port being opened: the inputs are
/// told to open again once that open has ended and its connection is closed, not before.
#[test]
fn a_dropped_output_whose_open_ends_after_the_hold_ran_out_says_so_once_it_has_closed() {
    let _late = settled_late_tests();
    let (worker, handle, release, opens, closes) = worker_with_a_slow_open();
    let workers = list_of(vec![worker.clone()]);
    let _ = outputs_settled_late();
    let (held, all) = hold(workers, Duration::from_millis(100));
    assert!(!all, "the open is under way");
    drop(held);
    std::thread::sleep(Duration::from_millis(50));
    drop_output(workers, worker, handle);
    assert!(!outputs_settled_late(), "not told while the open's connection may be open");
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    while closes.load(Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(closes.load(Relaxed), 1, "what the open opened is closed");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut told = outputs_settled_late();
    while !told && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        told = outputs_settled_late();
    }
    assert!(told, "the inputs are told to open again");
    assert_eq!(opens.load(Relaxed), 1);
}

/// An `Output` dropped after a hold stopped waiting for its port being opened, while that hold
/// is not let go of yet: the inputs are told to open again once that open has closed.
#[test]
fn a_dropped_output_whose_open_ends_after_a_hold_still_under_way_ran_out_says_so_once_it_has_closed() {
    let _late = settled_late_tests();
    let (worker, handle, release, _, closes) = worker_with_a_slow_open();
    let workers = list_of(vec![worker.clone()]);
    let _ = outputs_settled_late();
    let (held, all) = hold(workers, Duration::from_millis(100));
    assert!(!all, "the open is under way");
    drop_output(workers, worker, handle);
    assert!(!outputs_settled_late(), "not told while the open's connection may be open");
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut told = false;
    while !told && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        told = outputs_settled_late();
    }
    assert!(told, "the inputs are told to open again");
    assert_eq!(closes.load(Relaxed), 1, "what the open opened is closed");
    drop(held);
}

/// A hold that ran out while a port was being opened, and that open ends before the hold is let
/// go of: the worker says it settled late, and stays held after the release until the inputs'
/// next hold has come and gone.
#[test]
fn an_open_that_ends_after_its_hold_ran_out_but_before_its_release_says_so() {
    let _late = settled_late_tests();
    let (worker, handle, release, opens, closes) = worker_with_a_slow_open();
    let workers = list_of(vec![worker.clone()]);
    let _ = outputs_settled_late();
    let (held, all) = hold(workers, Duration::from_millis(100));
    assert!(!all, "the open is under way");
    // The inputs open again while still holding; the open ends meanwhile.
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut told = false;
    while !told && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        told = outputs_settled_late();
    }
    assert!(told, "the inputs are told to open again");
    assert_eq!(closes.load(Relaxed), 1, "what the late open opened is closed, not taken");
    // Released: still parked, VOUT is not opened before the inputs' own hold has come and gone.
    drop(held);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(opens.load(Relaxed), 1);
    let (next, all) = hold(workers, Duration::from_secs(2));
    assert!(all, "answered at once: nothing is being opened");
    drop(next);
    let deadline = Instant::now() + Duration::from_secs(4);
    while opens.load(Relaxed) < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(opens.load(Relaxed), 2, "VOUT opened afresh after the inputs' hold");
    lock(workers).forget(handle.thread().id());
    drop(worker);
    handle.thread().unpark();
}

/// An open that panics counts as one that failed: a hold waiting for it is answered, and the
/// worker is not left waiting for it.
#[test]
fn a_hold_waiting_for_an_open_that_panics_is_answered() {
    let _late = settled_late_tests();
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let (release, gate) = channel::<()>();
    let gate = Mutex::new(gate);
    let opens = Arc::new(AtomicUsize::new(0));
    let opener = {
        let opens = opens.clone();
        ports::Opener::new(move |_: &str| -> Result<(FakePort, Option<String>), String> {
            opens.fetch_add(1, Relaxed);
            let _ = gate.lock().unwrap().recv();
            panic!("the MIDI system failed while opening");
        })
    };
    let handle = std::thread::spawn(move || drive_ports(view, Arc::new(Session::default()), rx, Arc::default(), Arc::default(), opener));
    let worker = WorkerSender { tx, worker: handle.thread().clone() };
    worker.send(routes(&[("VOUT", 0)], false)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while opens.load(Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    let workers = list_of(vec![worker.clone()]);
    let (answered, answer) = channel();
    let waiter = std::thread::spawn(move || {
        let (held, all) = hold(workers, Duration::from_secs(4));
        let _ = answered.send(all);
        held
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while lock(workers).holds == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    release.send(()).unwrap();
    assert_eq!(answer.recv_timeout(Duration::from_secs(4)), Ok(true), "answered once the open has failed");
    drop(waiter.join().unwrap());
    lock(workers).forget(handle.thread().id());
    drop(worker);
    handle.thread().unpark();
}

/// A hold released while its answer still waits for an open, then held again before that open
/// ends: the worker stays held until the second release.
#[test]
fn a_second_hold_before_a_late_open_ends_keeps_the_ports_closed_until_it_is_let_go_of() {
    let _late = settled_late_tests();
    let view = View::default();
    view.lock().unwrap().push(block(Instant::now(), 0., 48_000. * 600., Duration::ZERO));
    let (tx, rx) = channel();
    let (release, gate) = channel::<()>();
    let gate = Mutex::new(gate);
    let opens = Arc::new(AtomicUsize::new(0));
    let opener = {
        let opens = opens.clone();
        ports::Opener::new(move |_: &str| {
            if opens.fetch_add(1, Relaxed) == 0 {
                let _ = gate.lock().unwrap().recv();
            }
            Ok((FakePort::default(), None))
        })
    };
    let stats = Arc::new(Stats::default());
    let handle = {
        let stats = stats.clone();
        std::thread::spawn(move || drive_ports(view, Arc::new(Session::default()), rx, Arc::default(), stats, opener))
    };
    let worker = WorkerSender { tx, worker: handle.thread().clone() };
    worker.send(routes(&[("VOUT", 0)], false)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while opens.load(Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    let workers = list_of(vec![worker.clone()]);
    let (first, _) = hold(workers, Duration::from_millis(50));
    drop(first);
    let (second, all) = hold(workers, Duration::from_millis(50));
    assert!(!all, "the open is still under way");
    release.send(()).unwrap();
    // Longer than a worker that settled late stays parked: the second hold is what holds it.
    std::thread::sleep(PARKED + Duration::from_millis(300));
    assert!(!stats.connected().contains("VOUT"), "held by the second hold");
    assert_eq!(opens.load(Relaxed), 1);
    // The second hold stopped waiting before the open ended: let go of, the worker stays parked
    // as one that settled late, then opens VOUT.
    drop(second);
    let deadline = Instant::now() + PARKED + Duration::from_secs(4);
    while !stats.connected().contains("VOUT") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(stats.connected().contains("VOUT"), "opened once let go of and no longer parked");
    lock(workers).forget(handle.thread().id());
    drop(worker);
    handle.thread().unpark();
}

/// Two holds under way at once (two scans of inputs): the ports open again only when the last
/// one is let go of.
#[test]
fn overlapping_holds_keep_the_ports_closed_until_the_last_is_dropped() {
    let _late = settled_late_tests();
    let (tx, rx) = channel();
    let (wire, got) = channel::<()>();
    let handle = std::thread::spawn(move || {
        drive(View::default(), Arc::new(Session::default()), rx, Default::default(), Arc::default(), move |_| {
            let _ = wire.send(());
            Ok((FakePort::default(), None))
        })
    });
    let worker = WorkerSender { tx, worker: handle.thread().clone() };
    worker.send(routes(&[("VOUT", 0)], false)).unwrap();
    assert!(got.recv_timeout(Duration::from_secs(2)).is_ok(), "VOUT is open");
    let workers = list_of(vec![worker.clone()]);
    let (first, _) = hold(workers, Duration::from_secs(2));
    let (second, _) = hold(workers, Duration::from_secs(2));
    drop(first);
    assert!(got.recv_timeout(Duration::from_millis(400)).is_err(), "still held by the second hold");
    drop(second);
    assert!(got.recv_timeout(Duration::from_secs(2)).is_ok(), "opened again after the last");
    lock(workers).forget(handle.thread().id());
    drop(worker);
    handle.thread().unpark();
}
