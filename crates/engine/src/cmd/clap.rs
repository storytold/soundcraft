//! Third-party CLAP plugins: discovery (`engine.clap_plugins`) and id lookup shared by the mixer
//! commands. Hosting itself lives in `soundcraft-clap-host`.
use super::{CommandSpec, always};

use crate::cmd;
use crate::plugin_catalog::Format;
use serde_json::{Value, json};
use soundcraft_dsp::PluginInfo;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        query "engine.clap_plugins",
        "List CLAP Plugins",
        [],
        None,
        "{rescan?: bool (refused while a scan runs in the background)} → [{id: \"clap:…\", plugin_id, name, vendor, version, description, features, category, is_instrument, path}]",
        always,
        |e, p| {
            let list = if p.get("rescan").and_then(Value::as_bool).unwrap_or(false) {
                super::plugins::not_while_scanning(e, "engine.clap_plugins", &[Format::Clap])?;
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

/// The name of a hosted plugin that is kept switched off because an earlier run ended inside it.
pub(crate) fn held_name(id: &str) -> Option<String> {
    soundcraft_clap_host::held_name(id).or_else(|| soundcraft_vst3_host::held_name(id)).or_else(|| soundcraft_au_host::held_name(id))
}

/// The error for a plugin [`plugin_info`] doesn't know: not installed, or kept switched off.
pub(super) fn unknown_plugin(cmd: &str, id: &str) -> crate::EngineError {
    held_error(cmd, id).unwrap_or_else(|| super::bad(cmd, format!("unknown plugin `{id}`")))
}

pub(super) fn held_error(cmd: &str, id: &str) -> Option<crate::EngineError> {
    let name = held_name(id)?;
    let why = soundcraft_dsp::plugin_activity::held_reason();
    Some(super::bad(cmd, format!("`{name}` isn't loaded: {why} (plugins.load_again loads it)")))
}

/// The names of the plugins in `s` that are kept switched off, each with its track, so that whoever renders it can say
/// what is missing.
pub(crate) fn held_by_track(s: &soundcraft_model::Session) -> Vec<(soundcraft_model::TrackId, String)> {
    s.tracks.iter().flat_map(|t| held_heard(t).into_iter().map(|(name, _)| (t.id, name))).collect()
}

/// Whether any plugin of `s` is kept switched off, heard or not.
pub(super) fn holds_any(s: &soundcraft_model::Session) -> bool {
    s.tracks.iter().any(|t| t.instrument.iter().chain(t.mixer.inserts.iter().flatten()).any(|i| held_name(&i.plugin).is_some()))
}

/// The switched-off plugins `t` would be heard through, and whether each is its instrument. Not those of an inactive
/// track, or an insert that is bypassed or inactive itself: they would add nothing if they were loaded.
pub(crate) fn held_heard(t: &soundcraft_model::Track) -> Vec<(String, bool)> {
    let inserts = t.mixer.inserts.iter().flatten().filter(|i| i.active && !i.bypass).map(|i| (i, false));
    let all = t.instrument.iter().map(|i| (i, true)).chain(inserts).filter(|_| !t.inactive);
    all.filter_map(|(i, instrument)| Some((held_name(&i.plugin)?, instrument))).collect()
}

/// The name of the switched-off plugin whose setting `param` automates on `t`. The value it stands at isn't known,
/// so a command that writes current values leaves its lanes as they are.
pub(crate) fn held_lane(t: &soundcraft_model::Track, param: &soundcraft_model::AutoParam) -> Option<String> {
    use soundcraft_model::TrackPlugins as _;
    let soundcraft_model::AutoParam::Plugin { slot, .. } = param else { return None };
    held_name(&t.plugin_at(*slot)?.plugin)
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
