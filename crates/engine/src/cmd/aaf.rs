use super::{CommandSpec, always, bad, str_param};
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
