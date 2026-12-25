//! VST3 connection delivery through the offline render idle, on the process main thread
//! (`harness = false`: the standard harness never runs tests there). The fixture's processor
//! posts a message to its controller per offline `process` block, and the controller reports
//! the thread its `notify` ran on in its state. Delivering on the render idle's own thread when
//! that is not the UI thread breaks the VST3 interface contract, offline rendering included —
//! so a worker-driven idle must leave the message queued for the main thread. No editor handle
//! is created: reading the report cannot drain the connection queues itself.

mod common;

use soundcraft_dsp::Plugin as _;

/// The controller state's second f64 is its latest connection-delivery report. It lives inside
/// SoundCraft's `SCV3` container after the component state.
fn conn_report(p: &mut soundcraft_vst3_host::Vst3Plugin) -> f64 {
    let blob = p.save_state().expect("the fixture has a state");
    assert!(blob.starts_with(b"SCV3"), "Orion-Studio VST3 state container");
    let component_len = u32::from_le_bytes(blob[4..8].try_into().unwrap()) as usize;
    let controller_len_at = 8 + component_len;
    let controller_len = u32::from_le_bytes(blob[controller_len_at..controller_len_at + 4].try_into().unwrap()) as usize;
    assert!(controller_len >= 16, "the fixture controller state carries freq plus the report");
    let controller_at = controller_len_at + 4;
    f64::from_le_bytes(blob[controller_at + 8..controller_at + 16].try_into().unwrap())
}

fn main() {
    soundcraft_vst3_host::register_ui_thread();
    // nextest lists custom-harness tests with `--list`; each binary here is one test.
    if std::env::args().any(|a| a == "--list") {
        println!("conn_offline_main_thread: test");
        return;
    }
    let dir = common::fixture_dir();
    let gain = soundcraft_vst3_host::scan_paths(&[dir.to_path_buf()]).into_iter().find(|d| d.name == "Fixture Gain").expect("fixture").id;
    let mut p = soundcraft_vst3_host::instantiate_plugin(&gain).expect("instantiate");

    p.set_offline(true);
    p.prepare(48_000.0, 256, 2);
    let mut io = vec![vec![0.5f32; 256]; 2];
    // The offline render loop's shape: a block, the render idle, the next block. One block is
    // enough for the fixture to post its sync message into the connection proxy's queue.
    p.process(&mut io, 256);

    // Driven on a worker thread, the render idle must not deliver there: the message waits for
    // the registered UI thread instead of running the controller's `notify` where the contract
    // forbids. Name the worker "main" too: a thread's name must not pass as its identity.
    let mut p = std::thread::Builder::new()
        .name("main".into())
        .spawn(move || {
            soundcraft_dsp::Plugin::idle(&mut p);
            p
        })
        .expect("spawn the render worker")
        .join()
        .expect("the render worker panicked");
    let before = conn_report(&mut p);
    assert!(before.is_nan(), "the worker idle delivered the message (the fixture reported {before})");

    // Driven on the main thread, as SoundCraft's bounce and CLI drivers run, the render idle
    // delivers — and the fixture reports that `notify` ran on the module's UI thread. The report
    // is 1.0 only when both the right thread and the first payload arrived.
    soundcraft_dsp::Plugin::idle(&mut p);
    let report = conn_report(&mut p);
    assert!(report > 0.5, "the offline idle did not deliver on the UI thread (the fixture reported {report})");

    // From its second offline block the fixture rewrites one reusable host message and posts it
    // twice before this idle. Both deliveries must observe the newest payload: deferred delivery
    // preserves order and storage lifetime, but is not a send-time snapshot. The controller's
    // report stays over the boolean threshold only when that pair arrives with the newest data.
    p.process(&mut io, 256);
    soundcraft_dsp::Plugin::idle(&mut p);
    let repeated = conn_report(&mut p);
    assert!(repeated > 0.5, "a reused message did not deliver its newest contents (the fixture reported {repeated})");
    println!("conn_offline_main_thread: ok");
}
