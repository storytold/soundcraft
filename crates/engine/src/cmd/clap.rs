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

/// The error for a plugin [`plugin_info`] doesn't know: kept switched off, else what [`no_plugin`] says.
pub(super) fn unknown_plugin(cmd: &str, id: &str) -> crate::EngineError {
    held_error(cmd, id).unwrap_or_else(|| super::bad(cmd, no_plugin(id)))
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

/// Whether `s` uses installed plugins and none of them, heard or not, is kept switched off.
pub(super) fn has_all_back(s: &soundcraft_model::Session) -> bool {
    let used = s.tracks.iter().flat_map(|t| t.instrument.iter().chain(t.mixer.inserts.iter().flatten()));
    let mut installed = used.filter(|i| soundcraft_mix::is_third_party(&i.plugin)).peekable();
    installed.peek().is_some() && installed.all(|i| held_name(&i.plugin).is_none())
}

/// `s` without the plugins that are switched off now, each slot left empty.
pub(crate) fn without_held(mut s: std::sync::Arc<soundcraft_model::Session>) -> std::sync::Arc<soundcraft_model::Session> {
    let held = |i: &Option<soundcraft_model::Insert>| i.as_ref().is_some_and(|i| held_name(&i.plugin).is_some());
    if s.tracks.iter().any(|t| held(&t.instrument) || t.mixer.inserts.iter().any(held)) {
        for t in &mut std::sync::Arc::make_mut(&mut s).tracks {
            for slot in t.mixer.inserts.iter_mut().chain([&mut t.instrument]).filter(|i| held(i)) {
                *slot = None;
            }
        }
    }
    s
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
    matches!(id, "reverb" | "room_reverb" | "plate_reverb" | "ir_reverb")
        || soundcraft_clap_host::mono_to_stereo(id)
        || soundcraft_vst3_host::mono_to_stereo(id)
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
    let trying = soundcraft_mix::plugin_trying(id);
    let known = plugin_info(id).is_some();
    let reason = soundcraft_clap_host::failure_reason(id).or_else(|| soundcraft_vst3_host::failure_reason(id));
    if let Some(why) = why_not(trying, reason, known) {
        return format!("cannot use plugin {plugin}{why}");
    }
    if id.starts_with(soundcraft_au_host::ID_PREFIX) {
        return format!("cannot use plugin {plugin}: the Audio Unit isn't installed here or couldn't be loaded");
    }
    format!("unknown plugin `{id}`")
}

/// The end of [`no_plugin`]'s message for a plugin that is being tried, that failed for `reason`, or that is `known`.
fn why_not(trying: bool, reason: Option<String>, known: bool) -> Option<String> {
    match reason {
        // Also when it is known: it worked before, and then refused another instance.
        Some(why) if !trying => Some(format!(": {why}")),
        // Known with no reason: its try ended since the caller asked, so it can be used now.
        _ => (trying || known).then(|| " yet: it is still being tried or loaded before its first use".to_string()),
    }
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

    /// A plugin that is known but refused another instance is named with that reason, not as one still being tried.
    #[test]
    fn a_plugin_that_refused_another_instance_says_why() {
        let refused = || Some("only one at a time".to_string());
        let said = |trying, reason, known| super::why_not(trying, reason, known).unwrap();
        assert!(said(false, refused(), true).contains("only one at a time"));
        assert!(said(true, refused(), false).contains("still being tried"), "a new try is on");
        assert!(said(false, None, true).contains("still being tried"));
        assert!(super::why_not(false, None, false).is_none(), "not known at all");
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
