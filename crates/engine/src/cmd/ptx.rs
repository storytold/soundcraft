use super::{CommandSpec, always, bad, str_param};
use crate::Engine;
use crate::cmd;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "file.preview_ptx", "Analyze Session (.ptx)", [], None, "{path, media_dir?} — read-only analysis: media inventory, sample rate, constant tempo, version, track and clip structure (clip positions are not decoded)", always, |_,p| {
            let path = str_param(p,"path").ok_or_else(|| bad("file.preview_ptx","path required"))?;
            crate::ptx::preview(path, str_param(p,"media_dir"))
        }),
        cmd!(
            "file.import_ptx",
            "Session Data (.ptx)...",
            [],
            None,
            "{path, media_dir?} — merges the decoded tracks, clips and sources into the session, keeping the media files as external references; the constant tempo lands on an empty session; undoable",
            stopped,
            |e, p| {
                stopped(e).map_err(|why| bad("file.import_ptx", why))?;
                let (session, report) = crate::ptx::import_into(e.session(), p)?;
                *e.session_mut() = session;
                Ok(report)
            }
        ),
    ]
}
fn stopped(e: &Engine) -> std::result::Result<(), String> {
    if e.transport.playing || e.transport.recording { Err("Stop playback and recording before importing session data".into()) } else { Ok(()) }
}
