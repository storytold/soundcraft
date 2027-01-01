//! Restore missing audio using the same reader as session open.
use super::{CommandSpec, always, bad, str_param};
use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::SourceId;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "media.relink",
        "Relink Audio",
        [],
        None,
        "{source: id, path, allow_unverified?: false} — link missing audio to the selected file",
        always,
        relink
    )]
}

fn relink(e: &mut Engine, p: &Value) -> Result<Value> {
    let invalid = |msg: &str| bad("media.relink", msg);
    let id = SourceId(p.get("source").and_then(Value::as_u64).ok_or_else(|| invalid("source id required"))?);
    let path = str_param(p, "path").filter(|path| !path.trim().is_empty()).ok_or_else(|| invalid("path required"))?;
    let s = e.session();
    let src = s.sources.iter().find(|x| x.id == id).ok_or_else(|| invalid("unknown source"))?;
    if s.pool.contains(id) {
        return Err(invalid("audio is already loaded"));
    }
    if src.media_identity.is_some() {
        return Err(invalid("rescan Media Folders for this recording"));
    }
    let rate = s.sample_rate.hz();
    if src.sample_rate != rate || src.frames == 0 {
        return Err(invalid("invalid source length or sample rate"));
    }
    if src.reference.digest.is_none() && p.get("allow_unverified").and_then(Value::as_bool) != Some(true) {
        return Err(invalid("confirm the selected recording first"));
    }
    let same = |other: &soundcraft_model::Source| {
        other.id == id
            || (!src.path.is_empty()
                && other.path == src.path
                && other.media_identity.is_none()
                && other.reference.digest == src.reference.digest
                && other.reference.external == src.reference.external
                && (other.frames, other.channels, other.sample_rate) == (src.frames, src.channels, rate)
                && !s.pool.contains(other.id))
    };
    let ids: std::collections::HashSet<_> = s.sources.iter().filter(|x| same(x)).map(|x| x.id).collect();
    let whole = std::iter::once(s).chain(e.kept_docs()).flat_map(|doc| doc.tracks.iter()).flat_map(crate::plugin_sources).any(|i| ids.contains(&i));
    let file = std::path::absolute(path).map_err(|err| EngineError::Io(err.to_string()))?;
    let stored = crate::io::relink_path(&file)?;
    // Like a linked import, this path must be usable when the current
    // session opens again, including the restriction to its own share.
    let session = std::path::Path::new(e.path.as_deref().unwrap_or_default());
    crate::io::stored_path(stored, session).map_err(EngineError::Io)?;
    crate::file_access::check_read(&file).map_err(EngineError::Io)?;
    if e.media_catalog.left_behind(&file) {
        return Err(invalid("the recording drive is disconnected; reconnect it or choose another file"));
    }
    use crate::io::managed::{Want, load_source};
    let hold = crate::io::Hold { whole, room: crate::io::remaining_decoded_audio(e.session()) };
    let loaded = load_source(src, &file, Want { rate, quality: e.src_quality(), hold, overviews: None })?;
    let s = e.session_mut();
    for x in s.sources.iter_mut().filter(|x| ids.contains(&x.id)) {
        x.path = stored.to_owned();
        x.format = loaded.metadata.0;
        x.unsaved = false;
        x.reference.external = true;
        x.reference.location = Some(Ok(file.clone()));
        x.reference.digest = Some(loaded.digest);
        s.pool.insert(x.id, loaded.audio.clone());
    }
    Ok(json!({"source":id.0,"relinked":ids.len(),"path":stored}))
}
