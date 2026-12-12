//! Third-party Audio Units: discovery (`engine.au_plugins`). Hosting itself lives in
//! `soundcraft-au-host`; id lookup for the mixer commands is shared with CLAP in
//! `cmd::clap::plugin_info`.
use super::{CommandSpec, always};

use crate::EngineError;
use crate::cmd;
use serde_json::{Value, json};

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        query "engine.au_plugins",
        "List Audio Units",
        [],
        None,
        "{rescan?: bool} → [{id: \"au:<type>:<subtype>:<manufacturer>\", name, vendor, version, component_type, subtype, manufacturer, category, is_instrument}]; an error where Audio Units cannot be hosted (Windows, Linux)",
        always,
        |_, p| {
            if !soundcraft_au_host::supported() {
                return Err(EngineError::Unsupported(soundcraft_au_host::AuError::Unsupported.to_string()));
            }
            let list = if p.get("rescan").and_then(Value::as_bool).unwrap_or(false) {
                soundcraft_au_host::rescan()
            } else {
                soundcraft_au_host::scan()
            };
            Ok(json!(list))
        }
    )]
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;

    /// An empty list would read as "none installed", so platforms that cannot host Audio Units
    /// say so instead.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn au_plugins_says_when_the_platform_has_no_audio_units() {
        let mut e = Engine::default();
        for p in [json!({}), json!({"rescan": true})] {
            let err = e.execute("engine.au_plugins", &p).unwrap_err();
            assert_eq!(err.to_string(), "unsupported: Audio Units are not supported on this platform");
        }
    }

    /// The list is cached; only `rescan: true` reads the system's registry again.
    #[cfg(target_os = "macos")]
    #[test]
    fn au_plugins_lists_again_only_when_asked_to_rescan() {
        let mut e = Engine::default();
        let first = e.execute("engine.au_plugins", &json!({})).unwrap();
        assert!(first.as_array().is_some_and(|a| !a.is_empty()), "Apple's own units are always there");
        // Nothing else in this test binary rescans, and the cache is filled now.
        let listed = soundcraft_au_host::listings();
        assert_eq!(e.execute("engine.au_plugins", &json!({})).unwrap(), first);
        assert_eq!(e.execute("engine.au_plugins", &json!({"rescan": false})).unwrap(), first);
        assert_eq!(soundcraft_au_host::listings(), listed, "a plain query answers from the cache");
        let again = e.execute("engine.au_plugins", &json!({"rescan": true})).unwrap();
        assert_eq!(soundcraft_au_host::listings(), listed + 1, "rescan reads the registry again");
        assert_eq!(again, first, "nothing was installed in between");
    }

    /// Apple's own Audio Units ship with every Mac: the list names one, and `mix.insert` takes
    /// the id the list gives for it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_listed_audio_unit_inserts_by_its_id() {
        let mut e = Engine::default();
        let list = e.execute("engine.au_plugins", &json!({})).unwrap();
        let bandpass = list.as_array().and_then(|a| a.iter().find(|d| d["id"] == "au:aufx:bpas:appl")).cloned().unwrap_or_default();
        assert_eq!(bandpass["is_instrument"], json!(false), "Apple AUBandpass is listed as an effect");
        e.execute("track.new", &json!({})).unwrap();
        let t = e.session().tracks[0].id.0;
        let r = e.execute("mix.insert", &json!({"track": t, "plugin": bandpass["id"]}));
        assert_eq!(r.map(|v| v["plugin"].clone()), Ok(json!("au:aufx:bpas:appl")));
    }
}
