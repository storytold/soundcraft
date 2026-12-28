//! The plugin hosts' folders are shared by the whole process, and every test that sets a settings folder replaces them.
//! So this test has a binary of its own instead of a place in `it`.

use serde_json::json;
use soundcraft_engine::Engine;

#[test]
fn saved_folders_reach_the_hosts_when_the_settings_folder_is_set() {
    let base = std::env::temp_dir().join(format!("sc-saved-folders-{}", std::process::id()));
    let (dir, extra) = (base.join("settings"), base.join("extra"));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&extra).unwrap();
    let mut a = Engine::default();
    a.set_settings_dir(&dir);
    a.execute("plugins.add_folder", &json!({"format": "clap", "path": extra.display().to_string()})).unwrap();
    // A new run: the hosts know no user folders yet, and no plugins.* command has run.
    soundcraft_clap_host::set_search_dirs(Vec::new());
    let mut b = Engine::default();
    b.set_settings_dir(&dir);
    assert!(soundcraft_clap_host::search_dirs().1.contains(&extra), "searched from the first scan of the run");
    let _ = std::fs::remove_dir_all(&base);
}
