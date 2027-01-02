use super::{CommandSpec, always, bad, str_param};
use crate::Engine;
use crate::cmd;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "file.preview_dawproject", "Analyze DAWproject", [], None, "{path: .dawproject} — read-only: its tracks, tempo and markers, and in `warnings` what an import leaves out", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("file.preview_dawproject", "`path` required"))?;
            crate::dawproject::preview(e, path)
        }),
        cmd!(
            "file.import_dawproject",
            "Session Data (DAWproject)...",
            ["File", "Import"],
            None,
            "{path: .dawproject, selected?: [track indices from file.preview_dawproject] (every track when left out), markers?: true} — new tracks and folders with their audio clips, clip gain, fades, volume, pan, mute and markers; a session with no tracks also takes the song's tempo, meter, sample rate, main fader and solos. The audio is copied into the session. `warnings` names what did not carry over; undoable",
            stopped,
            |e, p| {
                stopped(e).map_err(|why| bad("file.import_dawproject", why))?;
                let offered = e.take_dawproject();
                let (session, report) = crate::dawproject::import_into(e, p, offered)?;
                *e.session_mut() = session;
                Ok(report)
            }
        ),
    ]
}

fn stopped(e: &Engine) -> std::result::Result<(), String> {
    if e.transport.playing || e.transport.recording { Err("Stop playback and recording before importing session data".into()) } else { Ok(()) }
}
