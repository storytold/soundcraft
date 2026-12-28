use super::{CommandSpec, always, bad, bool_or, has_selection, str_param, tracks_required};
use crate::Engine;
use crate::cmd;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "file.preview_aaf", "Analyze AAF", [], None, "{path: .aaf or .omf, media_dir, composition?} — read-only plan and source properties", always, |e,p| {
            let path = str_param(p,"path").ok_or_else(|| bad("file.preview_aaf","path required"))?;
            let media = str_param(p,"media_dir").ok_or_else(|| bad("file.preview_aaf","media_dir required"))?;
            crate::aaf::preview(e,path,media,str_param(p,"composition"))
        }),
        cmd!(
            "file.import_aaf",
            "Session Data (AAF)...",
            ["File", "Import"],
            None,
            "{plan: from file.preview_aaf (AAF or OMF), media_dir, selected:[track indices], media?: copy, mapping?: absolute|relative, offset_samples?: 0, markers?: true} — new editable tracks, and the markers of an AAF with embedded audio; copies selected sources with all available handles, and plays MXF recordings from where they are; undoable",
            stopped,
            |e, p| {
                stopped(e).map_err(|why| bad("file.import_aaf", why))?;
                let (session, report) = crate::aaf::import_into(e, p)?;
                *e.session_mut() = session;
                Ok(report)
            }
        ),
        cmd!(
            noundo "file.export_aaf",
            "Selected Tracks as New AAF/OMF...",
            ["File", "Export"],
            None,
            "{path: .aaf or .omf, tracks?, audio?: embedded|files, handles?: seconds, 2 by default, replace?: false} — audio tracks as an edit another program opens: clips, clip gain, fades, crossfades and (AAF) markers, a mono track for each channel; stretched clips and those with clip effects as they sound. `files`: the audio in a folder beside it → tracks, clips, rendered, warnings",
            has_selection,
            |e, p| {
                let id = "file.export_aaf";
                let path = str_param(p, "path").ok_or_else(|| bad(id, "`path` required"))?;
                let path = std::path::absolute(crate::io::written_file(id, path)).map_err(|err| crate::EngineError::Io(err.to_string()))?;
                let embed = match str_param(p, "audio") {
                    None | Some("embedded") => true,
                    Some("files") => false,
                    Some(_) => return Err(bad(id, "`audio` must be embedded or files")),
                };
                let handles = p.get("handles").and_then(serde_json::Value::as_f64).unwrap_or(2.0);
                let options = crate::aaf::export::Options { embed, handles, replace: bool_or(p, "replace", false) };
                Ok(serde_json::json!(crate::aaf::export::export(e, &path, &tracks_required(e, id, p)?, options)?))
            }
        ),
    ]
}
fn stopped(e: &Engine) -> std::result::Result<(), String> {
    if e.transport.playing || e.transport.recording { Err("Stop playback and recording before importing session data".into()) } else { Ok(()) }
}
