//! Source-only composition tools. The engine validates, places and records edits.
use super::{SoundApp, Tool, Value, integer, json, schema};

const EXAMPLE: &str = include_str!("../../../../examples/muz/windowlight.muz");
const REFERENCE: &str = include_str!("../../../../docs/muz-profile.md");

pub(super) fn tools() -> [Tool; 4] {
    let source = json!({"type":"string","minLength":1,"maxLength":soundcraft_engine::cmd::MAX_MUZ_SOURCE_BYTES,
        "description":"Complete UTF-8 .muz source, not a path. Limit 64 KiB."});
    let clip = json!({"type":"integer","minimum":1,"description":"Clip ID returned by muz_apply or list_clips."});
    [
        Tool::new("muz_reference", "Read the built-in .muz score profile and a runnable two-track example before composing.", schema(&[], &[]), false),
        Tool::new("muz_check", "Lint a complete .muz score without editing. Returns tempo, meter and note counts/spans by voice, or a diagnostic.", schema(&[("source", source.clone())], &["source"]), false),
        Tool::new("muz_read", "Read a score clip's original .muz, voice, current session revision and whether its piano roll still matches.", schema(&[("clip", clip.clone())], &["clip"]), false),
        Tool::new("muz_apply", "Create one instrument track per score voice at at_tick (default 0), OR revise a single clip using its ID and fresh revision from muz_read. One native Undo step.",
            schema(&[("source", source), ("at_tick", integer()), ("clip", clip), ("revision", integer()), ("voice", json!({"type":"string","minLength":1,"maxLength":128}))], &["source"]), true),
    ].map(|tool| tool.section("Composition"))
}

pub(super) fn call(app: &mut SoundApp, name: &str, args: &Value) -> Option<Result<Value, String>> {
    Some(match name {
        "muz_reference" if args.as_object().is_some_and(serde_json::Map::is_empty) => Ok(json!({"profile":REFERENCE,"example":EXAMPLE})),
        "muz_reference" => Err("muz_reference takes no arguments".into()),
        "muz_check" => app.run("muz.check", args.clone()),
        "muz_read" => app.run("muz.read", args.clone()),
        "muz_apply" => app.run("muz.apply", args.clone()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_wingman::Host;

    #[test]
    fn advertised_example_compiles_but_cannot_edit_during_recording() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.engine.transport.recording = true;
        let example = app.call("muz_reference", &json!({})).unwrap()["example"].as_str().unwrap().to_owned();
        let params = json!({"source":example});
        let revision = app.engine.revision;
        let checked = app.call("muz_check", &params).unwrap();
        assert_eq!(checked["tracks"].as_array().unwrap().len(), 2);
        assert!(app.call("muz_apply", &params).is_err());
        assert_eq!(app.engine.revision, revision);
    }
}
