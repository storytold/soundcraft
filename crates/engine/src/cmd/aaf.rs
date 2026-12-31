use super::file::refuse_replacing;
use super::{CommandSpec, always, bad, str_param, tracks_param};
use crate::Engine;
use crate::cmd;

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
            |e, p| {
                let path = str_param(p, "path").ok_or_else(|| bad("file.export_aaf", "`path` required"))?;
                refuse_replacing(e, "file.export_aaf", std::path::Path::new(path), p)?;
                // `tracks_param` reads a non-array `tracks` as the current selection: refuse it here.
                if p.get("tracks").is_some_and(|t| !t.is_array()) {
                    return Err(bad("file.export_aaf", "`tracks` must be a list of track names or ids"));
                }
                let only = if p.get("tracks").is_some() || p.get("track").is_some() { Some(tracks_param(e, "file.export_aaf", p)?) } else { None };
                crate::io::export_aaf(e, path, only.as_deref(), p)
            }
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
