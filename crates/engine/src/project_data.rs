//! Opaque project data survives readers that do not implement the feature that authored it.

use crate::{EngineError, Result};
use serde::Deserialize;
use serde_json::Value;
use soundcraft_model::Session;
use std::collections::BTreeMap;
use std::sync::Arc;

mod bundle;

const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ProjectData {
    pub(crate) extensions: BTreeMap<String, Arc<Value>>,
    muz: BTreeMap<u64, Arc<Value>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Root {
    extensions: BTreeMap<String, Value>,
    tracks: Vec<Track>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Track {
    playlists: Vec<Playlist>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Playlist {
    clips: Vec<Clip>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Clip {
    id: u64,
    muz_source: Option<Value>,
}

fn error(e: impl std::fmt::Display) -> EngineError {
    EngineError::Io(format!("project metadata: {e}"))
}

impl ProjectData {
    pub(crate) fn is_empty(&self) -> bool {
        self.extensions.is_empty() && self.muz.is_empty()
    }

    pub(crate) fn read(text: &str) -> Result<Self> {
        // Only the retained fields allocate here; note arrays and media are skipped by serde.
        let root: Root = serde_json::from_str(text).map_err(error)?;
        let muz = root
            .tracks
            .into_iter()
            .flat_map(|t| t.playlists)
            .flat_map(|p| p.clips)
            .filter_map(|c| c.muz_source.map(|source| (c.id, Arc::new(source))))
            .collect();
        let data = Self { extensions: root.extensions.into_iter().map(|(key, value)| (key, Arc::new(value))).collect(), muz };
        data.check_size()?;
        Ok(data)
    }

    pub(crate) fn check_size(&self) -> Result<()> {
        struct Counter(usize);
        impl std::io::Write for Counter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 = self
                    .0
                    .checked_add(bytes.len())
                    .filter(|n| *n <= MAX_BYTES)
                    .ok_or_else(|| std::io::Error::other("more than 32 MiB of retained data"))?;
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        serde_json::to_writer(Counter(0), &(&self.extensions, &self.muz)).map_err(error)
    }

    pub(crate) fn write(&self, session: &Session) -> Result<String> {
        let text = session.to_json().map_err(error)?;
        if self.is_empty() {
            return Ok(text);
        }
        let mut root: Value = serde_json::from_str(&text).map_err(error)?;
        if !self.extensions.is_empty() {
            root["extensions"] = serde_json::to_value(&self.extensions).map_err(error)?;
        }
        for track in root.get_mut("tracks").and_then(Value::as_array_mut).into_iter().flatten() {
            for playlist in track.get_mut("playlists").and_then(Value::as_array_mut).into_iter().flatten() {
                for clip in playlist.get_mut("clips").and_then(Value::as_array_mut).into_iter().flatten() {
                    // Newer typed writers own their source. A stock writer only fills an absent field;
                    // removed clips never acquire another clip's source and aren't written back.
                    if clip.get("muz_source").is_none()
                        && clip.get("content").and_then(|v| v.get("Midi")).is_some()
                        && let Some(source) = clip.get("id").and_then(Value::as_u64).and_then(|id| self.muz.get(&id))
                    {
                        clip["muz_source"] = (**source).clone();
                    }
                }
            }
        }
        serde_json::to_string_pretty(&root).map_err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn oversized_escaped_metadata_cannot_replace_a_saved_extension_or_dirty_the_session() {
        let mut engine = crate::Engine::default();
        let original = json!({"draft":"Keep this draft"});
        engine.set_project_extension("wingman", original.clone()).unwrap();
        engine.mark_clean();
        let revision = engine.autosave_revision();
        let escaped = Value::String("\0".repeat(MAX_BYTES / 4));
        assert!(engine.set_project_extension("wingman", escaped).is_err());
        assert_eq!(engine.project_extension("wingman"), Some(&original));
        assert_eq!(engine.autosave_revision(), revision);
        assert!(!engine.is_dirty() && !engine.can_undo());
    }

    #[test]
    fn an_unaware_session_writer_keeps_authored_source_and_opaque_extensions() {
        let mut value = serde_json::to_value(Session::default()).unwrap();
        let mut session = Session::default();
        let track = session.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, Some("Piano"));
        let id = session.alloc();
        session.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(soundcraft_model::Clip::midi(
            soundcraft_model::ClipId(id),
            "Phrase",
            0,
            48_000,
            Default::default(),
        ));
        value["tracks"] = serde_json::to_value(&session.tracks).unwrap();
        let source = json!({"voice":"piano","source":"authored pattern"});
        value["tracks"][0]["playlists"][0]["clips"][0]["muz_source"] = source.clone();
        value["extensions"] = json!({"wingman":{"version":1,"threads":[]},"another-feature":{"keep":true}});
        let input = serde_json::to_string(&value).unwrap();
        let data = ProjectData::read(&input).unwrap();
        let unaware = Session::from_json(&input).unwrap();
        let output: Value = serde_json::from_str(&data.write(&unaware).unwrap()).unwrap();
        assert_eq!(output["tracks"][0]["playlists"][0]["clips"][0]["muz_source"], source);
        assert_eq!(output["extensions"], value["extensions"]);
        let mut removed = unaware;
        removed.tracks.clear();
        assert!(!data.write(&removed).unwrap().contains("authored pattern"));
    }

    #[test]
    fn bundle_round_trip_keeps_project_extensions_without_changing_undo_or_audio() {
        let mut engine = crate::Engine::default();
        let before = engine.autosave_revision();
        let content = engine.revision;
        let extension = json!({"version":1,"current":{"draft":"unfinished request"}});
        engine.set_project_extension("wingman", extension.clone()).unwrap();
        assert_ne!(engine.autosave_revision(), before);
        assert_eq!(engine.revision, content);
        let unchanged = engine.autosave_revision();
        engine.set_project_extension("wingman", extension.clone()).unwrap();
        assert_eq!(engine.autosave_revision(), unchanged);
        assert!(engine.is_dirty());
        assert!(!engine.can_undo());
        let (bytes, session) = crate::io::session_bundle(engine.session()).unwrap();
        let bytes = engine.project_data.bundle(bytes, &session).unwrap();
        let mut restored = crate::Engine::default();
        crate::io::open_session_bytes(&mut restored, "project.scraftz", &bytes).unwrap();
        assert_eq!(restored.project_extension("wingman"), Some(&extension));
        assert!(!restored.is_dirty());
        assert!(!restored.can_undo());
        restored.replace_session(Session::default());
        assert!(restored.project_extension("wingman").is_none());
    }
}
