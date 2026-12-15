//! Test-only native library the VST3 fixture depends on at load time on Windows.

#[unsafe(no_mangle)]
pub extern "C" fn vst3_fixture_dependency_available() -> u32 {
    42
}
