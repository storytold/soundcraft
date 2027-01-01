use super::file::refuse_replacing;
use super::{CommandSpec, always, bad, str_param, tracks_param};
use crate::Engine;
use crate::cmd;
use serde_json::Value;
use soundcraft_interchange::aaf_export::Format;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "file.preview_aaf", "Analyze AAF", [], None, "{path: .aaf or .omf, media_dir, composition?} — read-only plan and source properties", always, |e,p| {
            let path = str_param(p,"path").ok_or_else(|| bad("file.preview_aaf","path required"))?;
            let media = str_param(p,"media_dir").ok_or_else(|| bad("file.preview_aaf","media_dir required"))?;
            crate::aaf::preview(e,path,media,str_param(p,"composition"))
        }),
        cmd!(noundo
            "file.export_aaf",
            "Selected Tracks as New AAF...",
            ["File", "Export"],
            None,
            "{path, tracks? (every audio track when left out), audio?: files|embedded, bit_depth?: 16|24, replace?: false (refused on Windows for an existing AAF)} — audio tracks, clips, clip gain, fades and markers; `notes` names what did not carry over. Who can open the export: on macOS, Linux and FreeBSD a new AAF, its WAV files and a new audio folder are private to you, and replacing an AAF gives the new WAV files its permissions; on Windows no permissions are set, so each new file and folder inherits those of the folder it is made in",
            always,
            |e, p| export(e, "file.export_aaf", p, Format::Aaf)
        ),
        cmd!(noundo
            "file.export_omf",
            "Selected Tracks as New OMF...",
            ["File", "Export"],
            None,
            "{path, tracks? (every audio track when left out), audio?: files|embedded, bit_depth?: 16|24, replace?: false (refused on Windows for an existing OMF)} — OMF 2.0 with audio tracks, clips, clip gain and fades, without markers, which OMF does not have; `notes` names what did not carry over. A session or recording longer than 2147483647 samples is refused. Who can open the export is as for file.export_aaf",
            always,
            |e, p| export(e, "file.export_omf", p, Format::Omf)
        ),
        cmd!(
            "file.import_aaf",
            "Session Data (AAF)...",
            ["File", "Import"],
            None,
            "{plan: from file.preview_aaf (AAF or OMF), media_dir, selected:[track indices], media?: copy, mapping?: absolute|relative, offset_samples?: 0, markers?: true} — new editable tracks, and the markers of an AAF with embedded audio; copies selected sources with all available handles, and plays MXF recordings from where they are; undoable",
            stopped,
            |e, p| {
                stopped(e).map_err(|why| bad("file.import_aaf", why))?;
                let offered = e.take_aaf();
                let (session, report) = crate::aaf::import_into(e, p, offered)?;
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
