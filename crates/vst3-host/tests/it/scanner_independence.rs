//! Real per-format scan entry points running at once. The CLAP fixture's gate holds that scan
//! inside plugin code (not an injected progress state), so the VST3 scan's completion is positive
//! interleaving proof rather than a wall-clock race.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::{clap_fixture, common};

/// Path of the installed CLAP fixture library (call after `fixture_dir`).
fn clap_fixture_library() -> PathBuf {
    let dir = clap_fixture::fixture_dir();
    if cfg!(target_os = "macos") { dir.join("vendor/Fixture.clap/Contents/MacOS/Fixture") } else { dir.join("vendor/Fixture.clap") }
}

/// The CLAP fixture's scan gate, held open in this process. Opening the already loaded library
/// again shares its copy, so these exported test hooks control the scan's own statics. Dropping
/// the guard releases the gate even when the test panics.
struct ScanGate {
    // Dropped last: the function pointers above must not outlive the library mapping.
    set: unsafe extern "C" fn(bool),
    entered: unsafe extern "C" fn() -> bool,
    _lib: libloading::Library,
}

impl ScanGate {
    /// Loads the installed fixture and arms its scan gate.
    #[allow(unsafe_code)] // test-only symbol lookup in the fixture
    fn arm() -> Self {
        type SetGate = unsafe extern "C" fn(bool);
        type Entered = unsafe extern "C" fn() -> bool;
        let lib = unsafe { libloading::Library::new(clap_fixture_library()) }.expect("open fixture library");
        let set = unsafe { lib.get::<SetGate>(b"fixture_set_scan_gate\0") }.map(|s| *s).expect("fixture_set_scan_gate symbol");
        let entered = unsafe { lib.get::<Entered>(b"fixture_scan_gate_entered\0") }.map(|s| *s).expect("fixture_scan_gate_entered symbol");
        unsafe { set(true) };
        ScanGate { set, entered, _lib: lib }
    }

    /// Whether a scan is inside the gate.
    #[allow(unsafe_code)]
    fn entered(&self) -> bool {
        unsafe { (self.entered)() }
    }

    /// Releases the gate. `Drop` does this too; the test calls it before waiting for the scan so
    /// the scan completes while the gate object is still in scope.
    #[allow(unsafe_code)]
    fn release(&self) {
        unsafe { (self.set)(false) };
    }
}

impl Drop for ScanGate {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        unsafe { (self.set)(false) };
    }
}

#[test]
fn vst3_scanning_completes_while_a_clap_scan_is_inside_its_plugin() {
    let clap_dir = clap_fixture::fixture_dir().to_path_buf();
    let gate = ScanGate::arm();
    let (clap_tx, clap_rx) = mpsc::channel();
    let clap_scan = std::thread::spawn(move || {
        let found = soundcraft_clap_host::scan_paths(&[clap_dir]);
        let _ = clap_tx.send(found.iter().any(|d| d.id == "clap:org.soundcraft.test.gain"));
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    while !gate.entered() {
        assert!(!clap_scan.is_finished(), "the CLAP scan ended before reaching the fixture's scan gate");
        assert!(Instant::now() < deadline, "the CLAP scan did not reach the fixture's scan gate");
        std::thread::sleep(Duration::from_millis(1));
    }

    let vst3_dir = common::fixture_dir().to_path_buf();
    let (vst3_tx, vst3_rx) = mpsc::channel();
    let vst3_scan = std::thread::spawn(move || {
        let found = soundcraft_vst3_host::scan_paths(&[vst3_dir]);
        let _ = vst3_tx.send(found.iter().any(|d| d.name == "Fixture Gain"));
    });
    let vst3_found = vst3_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|e| panic!("the VST3 scan did not complete while the CLAP scan was held in its plugin: {e}"));
    assert!(vst3_found, "the real VST3 scan found its fixture");
    assert!(!clap_scan.is_finished(), "the CLAP scan is still inside its plugin");

    gate.release();
    let clap_found =
        clap_rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|e| panic!("the CLAP scan did not complete once its gate was released: {e}"));
    assert!(clap_found, "the real CLAP scan found its fixture");
    clap_scan.join().expect("CLAP scan thread");
    vst3_scan.join().expect("VST3 scan thread");
}
