//! Third-party Audio Units: discovery (`engine.au_plugins`). Hosting itself lives in
//! `soundcraft-au-host`; id lookup for the mixer commands is shared with CLAP in
//! `cmd::clap::plugin_info`.
use super::{CommandSpec, always};

use crate::cmd;
use serde_json::{Value, json};

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        query "engine.au_plugins",
        "List Audio Units",
        [],
        None,
        "{rescan?: bool} → [{id: \"au:<type>:<subtype>:<manufacturer>\", name, vendor, version, component_type, subtype, manufacturer, category, is_instrument}] (empty off macOS)",
        always,
        |_, p| {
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

    #[test]
    fn au_plugins_query_returns_a_list() {
        let mut e = Engine::default();
        let v = e.execute("engine.au_plugins", &json!({})).unwrap();
        assert!(v.is_array());
        let again = e.execute("engine.au_plugins", &json!({"rescan": true})).unwrap();
        assert!(again.is_array());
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
