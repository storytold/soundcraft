//! Third-party CLAP plugins: discovery (`engine.clap_plugins`) and id lookup shared by the mixer
//! commands. Hosting itself lives in `soundcraft-clap-host`.
use super::{CommandSpec, always};

use crate::cmd;
use serde_json::{Value, json};
use soundcraft_dsp::PluginInfo;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        query "engine.clap_plugins",
        "List CLAP Plugins",
        [],
        None,
        "{rescan?: bool} → [{id: \"clap:…\", plugin_id, name, vendor, version, description, features, category, is_instrument, path}]",
        always,
        |_, p| {
            let list = if p.get("rescan").and_then(Value::as_bool).unwrap_or(false) {
                soundcraft_clap_host::rescan()
            } else {
                soundcraft_clap_host::scan()
            };
            Ok(json!(list))
        }
    )]
}

/// A built-in plugin's description, else a hosted CLAP (`clap:<id>`), VST3 (`vst3:<class id>`) or
/// Audio Units (`au:<type>:<subtype>:<manufacturer>`) plugin's.
pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
    soundcraft_dsp::plugin_info(id)
        .or_else(|| soundcraft_clap_host::plugin_info(id))
        .or_else(|| soundcraft_vst3_host::plugin_info(id))
        .or_else(|| soundcraft_au_host::plugin_info(id))
}

/// Whether the plugin makes stereo from a mono input: the built-in reverbs, or a hosted CLAP or
/// VST3 plugin that takes mono in with stereo out. Audio Units aren't asked.
pub fn mono_to_stereo(id: &str) -> bool {
    matches!(id, "room_reverb" | "plate_reverb") || soundcraft_clap_host::mono_to_stereo(id) || soundcraft_vst3_host::mono_to_stereo(id)
}

/// Test harness: hosted-plugin scans read only `CLAP_PATH`/`VST3_PATH` and added folders, never
/// the machine's installed plugins (some never let a test process exit once loaded).
#[cfg(test)]
pub(crate) fn leave_out_system_plugin_folders() {
    soundcraft_clap_host::set_system_folders(false);
    soundcraft_vst3_host::set_system_folders(false);
}

/// What to call the plugin `id`, also when it could not be loaded: its name, else the id.
pub fn hosted_plugin_name(id: &str) -> String {
    if let Some(info) = plugin_info(id) {
        return info.name.to_string();
    }
    // From the last scan: naming a plugin is no reason to scan now.
    let clap = || soundcraft_clap_host::cached()?.into_iter().find(|d| d.id == id).map(|d| d.name);
    let vst3 = || soundcraft_vst3_host::cached()?.into_iter().find(|d| d.id == id).map(|d| d.name);
    clap().or_else(vst3).unwrap_or_else(|| id.to_string())
}

/// What to say when [`plugin_info`] has nothing for `id`: why the plugin failed when it was tried, else that it isn't
/// known.
pub fn no_plugin(id: &str) -> String {
    let name = hosted_plugin_name(id);
    // The name for people, the id for scripts.
    let plugin = if name == id { format!("`{id}`") } else { format!("{name} (`{id}`)") };
    // Its try can have ended since the caller asked: then it can be used now.
    if soundcraft_mix::plugin_trying(id) || plugin_info(id).is_some() {
        return format!("cannot use plugin {plugin} yet: it is still being tried or loaded before its first use");
    }
    if id.starts_with(soundcraft_au_host::ID_PREFIX) {
        return format!("cannot use plugin {plugin}: the Audio Unit isn't installed here or couldn't be loaded");
    }
    soundcraft_clap_host::failure_reason(id)
        .or_else(|| soundcraft_vst3_host::failure_reason(id))
        .map_or_else(|| format!("unknown plugin `{id}`"), |why| format!("cannot use plugin {plugin}: {why}"))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;

    #[test]
    fn clap_plugins_query_returns_a_list() {
        crate::cmd::clap::leave_out_system_plugin_folders();
        let mut e = Engine::default();
        let v = e.execute("engine.clap_plugins", &json!({})).unwrap();
        assert!(v.is_array());
    }

    #[test]
    fn unknown_clap_insert_is_an_error() {
        crate::cmd::clap::leave_out_system_plugin_folders();
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let t = e.session().tracks[0].id.0;
        let r = e.execute("mix.insert", &json!({"track": t, "plugin": "clap:no.such.plugin"}));
        assert!(r.is_err());
        assert!(super::plugin_info("eq_7band").is_some());
        assert!(super::plugin_info("clap:no.such.plugin").is_none());
    }

    /// Apple's own Audio Units ship with every Mac, so `mix.insert` can be checked against one.
    #[cfg(target_os = "macos")]
    #[test]
    fn audio_units_insert_by_id() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let t = e.session().tracks[0].id.0;
        let r = e.execute("mix.insert", &json!({"track": t, "plugin": "au:aufx:bpas:appl"}));
        assert_eq!(r.map(|v| v["plugin"].clone()), Ok(json!("au:aufx:bpas:appl")), "Apple AUBandpass");
    }
}
