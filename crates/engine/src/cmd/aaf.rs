use super::file::refuse_replacing;
use super::{CommandSpec, always, bad, str_param, tracks_param};
use crate::Engine;
use crate::cmd;
use serde_json::Value;
use soundcraft_interchange::aaf_export::Format;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "file.preview_aaf", "Analyze AAF", [], None, "{path, media_dir, composition?} — read-only plan and source properties", always, |_,p| {
            let path = str_param(p,"path").ok_or_else(|| bad("file.preview_aaf","path required"))?;
            let media = str_param(p,"media_dir").ok_or_else(|| bad("file.preview_aaf","media_dir required"))?;
            crate::aaf::preview(path,media,str_param(p,"composition"))
        }),
        cmd!(noundo
            "file.export_aaf",
            "Selected Tracks as New AAF...",
            ["File", "Export"],
            None,
            "{path, tracks? (every audio track when left out), audio?: files|embedded, bit_depth?: 16|24, replace?: false} — audio tracks, clips, clip gain, fades and markers; `notes` names what did not carry over",
            always,
            |e, p| export(e, "file.export_aaf", p, Format::Aaf)
        ),
        cmd!(noundo
            "file.export_omf",
            "Selected Tracks as New OMF...",
            ["File", "Export"],
            None,
            "{path, tracks?, audio?: files|embedded, bit_depth?: 16|24, replace?: false} — OMF 2.0: audio tracks, clips, clip gain and fades (no markers); `notes` names what did not carry over",
            always,
            |e, p| export(e, "file.export_omf", p, Format::Omf)
        ),
        cmd!(
            "file.import_aaf",
            "Session Data (AAF)...",
            ["File", "Import"],
            None,
            "{plan, media_dir, selected:[track indices], media?: copy, mapping?: absolute|relative, offset_samples?: 0} — new tracks, full source handles, undoable",
            stopped,
            |e, p| {
                stopped(e).map_err(|why| bad("file.import_aaf", why))?;
                let (session, report) = crate::aaf::import_into(e.session(), p)?;
                *e.session_mut() = session;
                Ok(report)
            }
        ),
    ]
}
fn stopped(e: &Engine) -> std::result::Result<(), String> {
    if e.transport.playing || e.transport.recording { Err("Stop playback and recording before importing session data".into()) } else { Ok(()) }
}

fn export(e: &Engine, id: &str, p: &Value, format: Format) -> crate::Result<Value> {
    let path = str_param(p, "path").ok_or_else(|| bad(id, "`path` required"))?;
    refuse_replacing(e, id, std::path::Path::new(path), p)?;
    // `tracks_param` reads a non-array `tracks` as the current selection: refuse it here.
    if p.get("tracks").is_some_and(|t| !t.is_array()) {
        return Err(bad(id, "`tracks` must be a list of track names or ids"));
    }
    let only = if p.get("tracks").is_some() || p.get("track").is_some() { Some(tracks_param(e, id, p)?) } else { None };
    crate::io::export_interchange(e, path, only.as_deref(), p, format)
}
