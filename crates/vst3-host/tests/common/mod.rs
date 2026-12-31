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
    // SAFETY: `fixture_library()` resolves to this repository's test-built fixture binary.
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    // SAFETY: The fixture exports this NUL-terminated symbol with the declared ABI and signature;
    // `lib` remains alive while the borrowed symbol is called below.
    let set: libloading::Symbol<SetMode> = unsafe { lib.get(b"fixture_set_activation_mode\0") }.expect("fixture_set_activation_mode symbol");
    // SAFETY: This symbol has the fixture's `(bool, bool)` C signature and both arguments are
    // plain values.
    unsafe { set(fail_next_activate, forget_gain) };
}

/// Enables or disables the fixture gain processor's internal memory on this thread (cleared on
/// `setActive(true)`).
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn set_fixture_echo_memory(enabled: bool) {
    type SetEcho = unsafe extern "C" fn(bool);
    // SAFETY: `fixture_library()` resolves to this repository's test-built fixture binary.
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    // SAFETY: The fixture exports this NUL-terminated symbol with the declared ABI and signature;
    // `lib` remains alive while the borrowed symbol is called below.
    let set: libloading::Symbol<SetEcho> = unsafe { lib.get(b"fixture_set_echo_memory\0") }.expect("fixture_set_echo_memory symbol");
    // SAFETY: This symbol has the fixture's `(bool)` C signature and the argument is a plain
    // value.
    unsafe { set(enabled) };
}

/// Whether the fixture's gain allows only one copy of itself at a time, in the whole process.
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn set_fixture_one_copy(only: bool) {
    type SetOne = unsafe extern "C" fn(bool);
    // SAFETY: the library is the fixture this test run built; loading it runs no code that expects more.
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    // SAFETY: the fixture exports this name, and the function takes one `bool`.
    let set: libloading::Symbol<SetOne> = unsafe { lib.get(b"fixture_set_one_copy\0") }.expect("fixture_set_one_copy symbol");
    // SAFETY: called as declared, while `lib` keeps the library loaded.
    unsafe { set(only) };
}

/// Makes the fixture's gain controller report no usable gain value on this thread, or report it
/// again.
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn set_fixture_gain_hidden(hidden: bool) {
    type SetHidden = unsafe extern "C" fn(bool);
    // SAFETY: the library is the fixture this test run built; loading it runs no code that expects more.
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    // SAFETY: the fixture exports this name, and the function takes one `bool`.
    let set: libloading::Symbol<SetHidden> = unsafe { lib.get(b"fixture_set_gain_hidden\0") }.expect("fixture_set_gain_hidden symbol");
    // SAFETY: called as declared, while `lib` keeps the library loaded.
    unsafe { set(hidden) };
}

/// Makes the fixture's gain controller show a restored gain as twice what the component plays on
/// this thread, or show it as it is again.
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn set_fixture_gain_shown_doubled(doubled: bool) {
    type SetDoubled = unsafe extern "C" fn(bool);
    // SAFETY: the library is the fixture this test run built; loading it runs no code that expects more.
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    // SAFETY: the fixture exports this name, and the function takes one `bool`.
    let set: libloading::Symbol<SetDoubled> = unsafe { lib.get(b"fixture_set_gain_shown_doubled\0") }.expect("fixture_set_gain_shown_doubled symbol");
    // SAFETY: called as declared, while `lib` keeps the library loaded.
    unsafe { set(doubled) };
}

/// Turns on the messages Fixture Gain sends itself on this thread (see `fixture_set_messages` in the
/// fixture): 0 off, 1 on, 2 and 3 on with a component or a controller that fails to start.
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn set_fixture_messages(mode: u32) {
    type SetMode = unsafe extern "C" fn(u32);
    // SAFETY: the library is the fixture this test run built; loading it runs no code that expects more.
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    // SAFETY: the fixture exports this name, and the function takes one `u32`.
    let set: libloading::Symbol<SetMode> = unsafe { lib.get(b"fixture_set_messages\0") }.expect("fixture_set_messages symbol");
    // SAFETY: called as declared, while `lib` keeps the library loaded.
    unsafe { set(mode) };
}

/// How many of those messages arrived since the last call, and how many of them for an object that
/// was gone.
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn take_fixture_messages() -> (u32, u32) {
    type Take = unsafe extern "C" fn() -> u64;
    // SAFETY: the library is the fixture this test run built; loading it runs no code that expects more.
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    // SAFETY: the fixture exports this name, and the function takes nothing and returns a `u64`.
    let take: libloading::Symbol<Take> = unsafe { lib.get(b"fixture_take_messages\0") }.expect("fixture_take_messages symbol");
    // SAFETY: called as declared, while `lib` keeps the library loaded.
    let n = unsafe { take() };
    (n as u32, (n >> 32) as u32)
}

/// The fixture's `setActive`/`setProcessing` calls made on the calling thread since the last
/// call, and `freq=<normalized>` or `shape=<normalized>` for each new Freq or Shape value its
/// processor received, oldest first.
/// The host already loaded the library; opening it again shares that copy.
#[allow(unsafe_code, dead_code)] // test-only symbol lookup in the fixture; not every test binary uses it
pub fn take_fixture_calls() -> Vec<String> {
    type TakeLog = unsafe extern "C" fn(*mut u8, usize) -> usize;
    // SAFETY: `fixture_library()` resolves to this repository's test-built fixture binary.
    let lib = unsafe { libloading::Library::new(fixture_library()) }.expect("open fixture library");
    // SAFETY: The fixture exports this NUL-terminated symbol with the declared ABI and signature;
    // `lib` remains alive while the borrowed symbol is called below.
    let take: libloading::Symbol<TakeLog> = unsafe { lib.get(b"fixture_take_call_log\0") }.expect("fixture_take_call_log symbol");
    let mut buf = vec![0u8; 4096];
    // SAFETY: `buf` is writable for `buf.len()` bytes, and the fixture writes at most the supplied
    // capacity before returning the number of bytes written.
    let n = unsafe { take(buf.as_mut_ptr(), buf.len()) };
    let text = String::from_utf8(buf[..n].to_vec()).expect("utf8");
    if text.is_empty() { Vec::new() } else { text.split(',').map(str::to_owned).collect() }
}
