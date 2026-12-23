//! VST3 connection delivery through the offline render idle, on the process main thread
//! (`harness = false`: the standard harness never runs tests there). The fixture's processor
//! posts a message to its controller per offline `process` block, and the controller reports
//! the thread its `notify` ran on as a parameter edit. Delivering on the render idle's own
//! thread when that is not the UI thread breaks the VST3 interface contract, offline rendering
//! included — so a worker-driven idle must leave the message queued for the main thread.

mod common;

use soundcraft_dsp::Plugin as _;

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
    let mut ed = soundcraft_dsp::Plugin::editor(&mut p).expect("editor handle");
    assert_eq!(ed.idle().len(), 1, "the fixture's setup edit");

    p.set_offline(true);
    p.prepare(48_000.0, 256, 2);
    let mut io = vec![vec![0.5f32; 256]; 2];
    // The offline render loop's shape: a block, the render idle, the next block. One block is
    // enough for the fixture to post its sync message into the connection proxy's queue.
    p.process(&mut io, 256);

    // Driven on a worker thread, the render idle must not deliver there: the message waits for
    // the registered UI thread instead of running the controller's `notify` where the contract
    // forbids. Name the worker "main" too: a thread's name must not pass as its identity.
    // (The edit queue alone can't tell delivery apart here — reading it is itself a main-thread
    // idle — so the fixture's report carries the thread: 0.0 when the worker delivered, 1.0 on
    // the module's UI thread.)
    let mut p = std::thread::Builder::new()
        .name("main".into())
        .spawn(move || {
            soundcraft_dsp::Plugin::idle(&mut p);
            p
        })
        .expect("spawn the render worker")
        .join()
        .expect("the render worker panicked");

    // Driven on the main thread, as SoundCraft's bounce and CLI drivers run, the render idle
    // delivers — and the fixture reports that `notify` ran on the module's UI thread.
    soundcraft_dsp::Plugin::idle(&mut p);
    let report = ed.idle().into_iter().find(|(id, _)| id == "13").map(|(_, v)| v);
    let Some(v) = report else { panic!("the posted message was never delivered") };
    assert!(v > 0.5, "delivery ran off the UI thread (the fixture reported {v})");

    // From its second offline block the fixture rewrites one reusable host message and posts it
    // twice before this idle. Both deliveries must observe the newest payload: deferred delivery
    // preserves order and storage lifetime, but is not a send-time snapshot. The controller's
    // report stays over the boolean threshold only when that pair arrives with the newest data.
    p.process(&mut io, 256);
    soundcraft_dsp::Plugin::idle(&mut p);
    let repeated = ed.idle().into_iter().find(|(id, _)| id == "13").map(|(_, v)| v);
    let Some(v) = repeated else { panic!("the rewritten messages were never delivered") };
    assert!(v > 0.5, "a reused message did not deliver its newest contents (the fixture reported {v})");
    println!("conn_offline_main_thread: ok");
}
