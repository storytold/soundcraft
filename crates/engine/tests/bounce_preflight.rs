//! The public Bounce constructor refuses invalid input before staging a file.
use craft_audio::{EncodeFormat, EncodeOptions};
use soundcraft_engine::{Engine, io::Bounce};
use soundcraft_time::{MAX_POSITION, Range};

#[test]
fn malformed_render_windows_leave_existing_output_and_directory_untouched() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("delivery.wav");
    std::fs::write(&path, b"previous delivery").unwrap();
    let engine = Engine::default();
    let opts = EncodeOptions::new(EncodeFormat::Wav);
    for range in [Range { start: 2, end: 1 }, Range { start: i64::MIN, end: i64::MAX }, Range { start: MAX_POSITION, end: MAX_POSITION + 1 }] {
        assert!(Bounce::new(engine.session_arc(), &path, range, &opts, None, false, false).is_err(), "{range:?}");
        assert_eq!(std::fs::read(&path).unwrap(), b"previous delivery");
        assert_eq!(folder.path().read_dir().unwrap().count(), 1, "no staging file");
    }
}
