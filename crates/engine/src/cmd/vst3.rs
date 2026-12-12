//! Third-party VST3 plugins: discovery (`engine.vst3_plugins`). Hosting itself lives in
//! `soundcraft-vst3-host`; id lookup for the mixer commands is shared with CLAP in
//! `cmd::clap::plugin_info`.
use super::{CommandSpec, always};

use crate::cmd;
use serde_json::{Value, json};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "engine.vst3_plugins",
            "List VST3 Plugins",
            [],
            None,
            "{rescan?: bool} → [{id: \"vst3:<class id hex>\", class_id, name, vendor, version, sdk_version, sub_categories, category, is_instrument, path}]",
            always,
            |_, p| {
                let list = if p.get("rescan").and_then(Value::as_bool).unwrap_or(false) {
                    soundcraft_vst3_host::rescan()
                } else {
                    soundcraft_vst3_host::scan()
                };
                Ok(json!(list))
            }
        ),
        cmd!(
            query "engine.vst3_scan_errors",
            "VST3 Scan Errors",
            [],
            None,
            "{} → {search_paths: [folder], failures: [{path, error}]} — the standard folders and VST3_PATH the scan looks in, and the .vst3 files it found but could not load",
            always,
            |_, _| {
                soundcraft_vst3_host::scan();
                Ok(json!({
                    "search_paths": soundcraft_vst3_host::scan::default_search_paths(),
                    "failures": soundcraft_vst3_host::scan_failures(),
                }))
            }
        ),
    ]
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;

    #[test]
    fn vst3_plugins_query_returns_a_list() {
        let mut e = Engine::default();
        let v = e.execute("engine.vst3_plugins", &json!({})).unwrap();
        assert!(v.is_array());
    }

    #[test]
    fn vst3_scan_errors_reports_paths_and_failures() {
        let mut e = Engine::default();
        let v = e.execute("engine.vst3_scan_errors", &json!({})).unwrap();
        assert!(v["search_paths"].as_array().is_some_and(|p| !p.is_empty()));
        assert!(v["failures"].is_array());
    }

    #[test]
    fn unknown_vst3_insert_is_an_error() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let t = e.session().tracks[0].id.0;
        let id = "vst3:00000000000000000000000000000000";
        assert!(e.execute("mix.insert", &json!({"track": t, "plugin": id})).is_err());
        assert!(e.execute("mix.insert", &json!({"track": t, "plugin": "vst3:not-hex"})).is_err());
        assert!(crate::cmd::clap::plugin_info(id).is_none());
    }
}
