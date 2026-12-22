//! Shared by the integration tests: builds the fixture plugin (a cdylib outside the workspace)
//! and installs it as a `.vst3` bundle in a temp folder (`fixture.rs`), plus test-only symbol
//! lookups in the fixture.

mod fixture;
pub use fixture::fixture_dir;
use fixture::fixture_library;

/// Sets how the fixture's gain component behaves on this thread (see `fixture_set_activation_mode`
/// in the fixture): refuse the next `setActive(true)`, and/or reset its gain on every one.
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn set_fixture_activation_mode(fail_next_activate: bool, forget_gain: bool) {
    type SetMode = unsafe extern "C" fn(bool, bool);
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    let set: libloading::Symbol<SetMode> = unsafe { lib.get(b"fixture_set_activation_mode\0") }.expect("fixture_set_activation_mode symbol");
    unsafe { set(fail_next_activate, forget_gain) };
}

/// Enables or disables the fixture gain processor's internal memory on this thread (cleared on
/// `setActive(true)`).
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn set_fixture_echo_memory(enabled: bool) {
    type SetEcho = unsafe extern "C" fn(bool);
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    let set: libloading::Symbol<SetEcho> = unsafe { lib.get(b"fixture_set_echo_memory\0") }.expect("fixture_set_echo_memory symbol");
    unsafe { set(enabled) };
}

/// The last normalized Freq value the fixture gain processor received on this thread (NaN when
/// none yet).
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn fixture_received_freq() -> f64 {
    type Received = unsafe extern "C" fn() -> f64;
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    let get: libloading::Symbol<Received> = unsafe { lib.get(b"fixture_received_freq\0") }.expect("fixture_received_freq symbol");
    unsafe { get() }
}

/// The fixture's `setActive`/`setProcessing` calls made on the calling thread since the last
/// call, oldest first. The host already loaded the library; opening it again shares that copy.
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn take_fixture_calls() -> Vec<String> {
    type TakeLog = unsafe extern "C" fn(*mut u8, usize) -> usize;
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    let take: libloading::Symbol<TakeLog> = unsafe { lib.get(b"fixture_take_call_log\0") }.expect("fixture_take_call_log symbol");
    let mut buf = vec![0u8; 4096];
    let n = unsafe { take(buf.as_mut_ptr(), buf.len()) };
    let text = String::from_utf8(buf[..n].to_vec()).expect("utf8");
    if text.is_empty() { Vec::new() } else { text.split(',').map(str::to_owned).collect() }
}
