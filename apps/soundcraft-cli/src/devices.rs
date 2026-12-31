//! The machine's audio and MIDI devices, for the commands that play, record or list them. Built
//! without the `devices` feature there are none, and those commands say they need the window.

#[cfg(feature = "devices")]
pub(crate) use soundcraft_playback::headless::Devices;
#[cfg(feature = "devices")]
use soundcraft_playback::headless::StopSwitch;
use std::io::{BufReader, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "devices")]
use std::sync::{LazyLock, OnceLock};

/// Ends what this process plays or records.
#[cfg(feature = "devices")]
static STOP: LazyLock<StopSwitch> = LazyLock::new(StopSwitch::default);
/// Whether an MCP client gives the commands. Its take is autosaved by the engine's recovery.
#[cfg(feature = "devices")]
static SERVES: AtomicBool = AtomicBool::new(false);
/// Ends what the MCP client sends, as if it had left ([`ClientInput::new`]).
#[cfg(feature = "devices")]
static END_INPUT: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Make Ctrl+C, and a request to end this process, act as Stop while a command plays or records.
/// `run` and `script` then go on, so the take is saved; a second Ctrl+C ends the program at once.
/// While nothing runs they end it as before. A signal the parent ignored (`SIGHUP` under `nohup`)
/// stays ignored.
pub fn stop_on_ctrl_c() {
    #[cfg(feature = "devices")]
    if let Err(e) = listen() {
        log::warn!("Ctrl+C will end the program without saving a take: {e}");
    }
}

#[cfg(feature = "devices")]
fn asked_to_end() {
    if SERVES.load(Ordering::Acquire) {
        STOP.close();
        if let Some(end) = END_INPUT.get() {
            end();
        }
        // The server answers, keeps the take and ends the process, unless something holds it.
        std::thread::sleep(std::time::Duration::from_secs(10));
    } else if STOP.stop() {
        return;
    }
    std::process::exit(130);
}

#[cfg(feature = "devices")]
fn listen() -> Result<(), Box<dyn std::error::Error>> {
    match ctrlc::try_set_handler(asked_to_end) {
        // It takes all of its signals or none: one that is ignored must not cost the others.
        #[cfg(unix)]
        Err(ctrlc::Error::MultipleHandlers) => listen_to_the_rest(),
        done => Ok(done?),
    }
}

/// Listens to those of the signals that end a program which the parent did not ignore.
#[cfg(all(feature = "devices", unix))]
fn listen_to_the_rest() -> Result<(), Box<dyn std::error::Error>> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    // Only Linux says which are ignored. Elsewhere it is taken to be `nohup`'s.
    let ignored = std::fs::read_to_string("/proc/self/status").ok().and_then(|s| ignored_signals(&s)).unwrap_or(1 << (SIGHUP - 1));
    let heard = [SIGINT, SIGTERM, SIGHUP].into_iter().filter(|signal| ignored & (1 << (signal - 1)) == 0);
    let mut signals = signal_hook::iterator::Signals::new(heard)?;
    std::thread::Builder::new().name("signals".into()).spawn(move || signals.forever().for_each(|_| asked_to_end()))?;
    Ok(())
}

/// The signals `status` (`/proc/self/status`) lists as ignored, signal 1 in the lowest bit.
#[cfg(all(feature = "devices", unix))]
fn ignored_signals(status: &str) -> Option<u64> {
    let mask = status.lines().find_map(|line| line.strip_prefix("SigIgn:"))?;
    u64::from_str_radix(mask.trim(), 16).ok()
}

/// What an MCP client sends, read ahead on a thread: a command that plays or records holds the
/// server's own, and has to end when the client goes away.
pub(crate) struct ClientInput {
    /// An empty part is the end.
    parts: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    part: std::io::Cursor<Vec<u8>>,
    ended: Arc<AtomicBool>,
}

impl ClientInput {
    /// `gone` is called once `input` closes. The function that comes back ends the input at once:
    /// what was read ahead is left unread.
    fn new(
        mut input: impl Read + Send + 'static,
        gone: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<(BufReader<ClientInput>, impl Fn() + Send + Sync + 'static)> {
        let (tx, parts) = std::sync::mpsc::sync_channel(64);
        let ended = Arc::new(AtomicBool::new(false));
        let (wake, stop) = (tx.clone(), Arc::clone(&ended));
        let end = move || {
            stop.store(true, Ordering::Release);
            // For a reader that waits. When the channel is full, none does.
            let _ = wake.try_send(Ok(Vec::new()));
        };
        std::thread::Builder::new().name("mcp input".into()).spawn(move || {
            let mut part = vec![0; 1 << 16];
            loop {
                let read = match input.read(&mut part) {
                    Ok(0) => break,
                    Ok(n) => Ok(part[..n].to_vec()),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => Err(e),
                };
                let failed = read.is_err();
                if tx.send(read).is_err() || failed {
                    break;
                }
            }
            gone();
            let _ = tx.send(Ok(Vec::new()));
        })?;
        Ok((BufReader::new(ClientInput { parts, part: std::io::Cursor::default(), ended }), end))
    }

    /// The process's stdin.
    pub(crate) fn stdin() -> std::io::Result<BufReader<ClientInput>> {
        let (input, _end) = ClientInput::new(std::io::stdin(), || {
            #[cfg(feature = "devices")]
            STOP.close();
        })?;
        #[cfg(feature = "devices")]
        let _ = END_INPUT.set(Box::new(_end));
        Ok(input)
    }
}

impl Read for ClientInput {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if out.is_empty() || self.ended.load(Ordering::Acquire) {
                return Ok(0);
            }
            let n = self.part.read(out)?;
            if n > 0 {
                return Ok(n);
            }
            let Ok(part) = self.parts.recv() else { return Ok(0) };
            let part = part?;
            if part.is_empty() {
                self.ended.store(true, Ordering::Release);
            }
            self.part = std::io::Cursor::new(part);
        }
    }
}

/// The devices for `run` and `script`.
pub(crate) fn new() -> Devices {
    #[cfg(feature = "devices")]
    return Devices::default().with_audio_input().stopped_by(STOP.clone());
    #[cfg(not(feature = "devices"))]
    Devices::default()
}

#[cfg(not(feature = "devices"))]
#[derive(Default)]
pub(crate) struct Devices {}

#[cfg(not(feature = "devices"))]
impl Devices {
    pub(crate) fn execute(
        &mut self,
        _: &mut soundcraft_engine::Engine,
        _: &str,
        _: &serde_json::Value,
    ) -> Option<Result<serde_json::Value, soundcraft_engine::EngineError>> {
        None
    }
}

/// The most seconds an MCP client may play or record at a time. The server hears nothing from the
/// client while a command runs, so one that went away is noticed only when it is over.
#[cfg(feature = "devices")]
const MCP_SECONDS: f64 = 600.0;

/// The devices as headless MCP runs them. Unsaved takes are kept by the engine's own
/// `Keeper::Commands` recovery, which respects the session's confinement roots.
pub(crate) fn for_mcp() -> Box<dyn soundcraft_automation::DeviceCommands> {
    #[cfg(feature = "devices")]
    {
        SERVES.store(true, Ordering::Release);
        Box::new(McpDevices { devices: Devices::default().stopped_by(STOP.clone()).at_most(MCP_SECONDS) })
    }
    #[cfg(not(feature = "devices"))]
    {
        Box::new(new())
    }
}

#[cfg(not(feature = "devices"))]
impl soundcraft_automation::DeviceCommands for Devices {
    fn execute(
        &mut self,
        _: &mut soundcraft_engine::Engine,
        _: &str,
        _: &serde_json::Value,
    ) -> Option<Result<serde_json::Value, soundcraft_engine::EngineError>> {
        None
    }
}

#[cfg(feature = "devices")]
struct McpDevices {
    devices: Devices,
}

#[cfg(feature = "devices")]
fn report_recovery_error(e: &soundcraft_engine::Engine, done: &mut Result<serde_json::Value, soundcraft_engine::EngineError>) {
    if !e.is_dirty() {
        return;
    }
    let Some(why) = e.recovery.error() else { return };
    let note = format!("the take is not saved and could not be kept for later: {why}");
    match done {
        Ok(r) => {
            if let Some(problems) = r["problems"].as_array_mut() {
                problems.push(note.into());
            }
        }
        Err(err) => *err = soundcraft_engine::EngineError::Io(format!("{err}; {note}")),
    }
}

#[cfg(feature = "devices")]
impl soundcraft_automation::DeviceCommands for McpDevices {
    fn execute(
        &mut self,
        e: &mut soundcraft_engine::Engine,
        id: &str,
        p: &serde_json::Value,
    ) -> Option<Result<serde_json::Value, soundcraft_engine::EngineError>> {
        let mut done = self.devices.execute(e, id, p)?;
        let took = id == "transport.record" && done.as_ref().is_ok_and(|r| r["clips"].as_array().is_some_and(|c| !c.is_empty()));
        // Tell a client that is still reading when the engine's autosave failed; flush synchronously
        // once the input has closed so the answer reflects the final write attempt.
        if took || STOP.is_closed() {
            soundcraft_engine::recovery::keep_changes(e);
            if STOP.is_closed() {
                let _ = e.recovery.flush();
            }
            report_recovery_error(e, &mut done);
        }
        Some(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

    #[test]
    fn a_client_that_leaves_is_noticed_before_its_lines_are_read() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (mut input, _) = ClientInput::new(std::io::Cursor::new(b"one\ntwo".to_vec()), move || tx.send(()).unwrap()).unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        assert_eq!(input.by_ref().lines().map(Result::unwrap).collect::<Vec<_>>(), ["one", "two"]);
    }

    #[cfg(feature = "devices")]
    #[test]
    fn the_take_of_a_client_that_left_is_offered_for_recovery_once() {
        use soundcraft_automation::Backend;
        use soundcraft_engine::recovery::Keeper;
        let root = std::env::temp_dir().join(format!("sc-mcp-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut e = soundcraft_engine::Engine::default();
        e.recovery.folder = Some(root.clone());
        e.recovery.keeper = Keeper::Commands;
        let mut h = soundcraft_automation::Headless::new(e).with_devices(Box::new(McpDevices { devices: Devices::default() }));
        h.call("engine.execute", serde_json::json!({"command": "track.new", "params": {"name": "Keys"}})).unwrap();
        drop(h);
        let left = soundcraft_engine::autosave::leftovers(&root);
        assert_eq!(left.len(), 1);
        let mut back = soundcraft_engine::Engine::default();
        soundcraft_engine::autosave::recover(&mut back, &left[0]).unwrap();
        assert_eq!(back.session().tracks[0].name, "Keys");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A request to end the process comes while the server waits for the client's next line.
    #[test]
    fn an_input_that_is_ended_does_not_wait_for_the_client() {
        struct Open(std::sync::mpsc::Receiver<()>);
        impl Read for Open {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                let _ = self.0.recv();
                Ok(0)
            }
        }
        let (client, open) = std::sync::mpsc::channel();
        let (mut input, end) = ClientInput::new(Open(open), || {}).unwrap();
        let reader = std::thread::spawn(move || input.read_line(&mut String::new()).unwrap());
        end();
        assert_eq!(reader.join().unwrap(), 0);
        drop(client);
    }

    #[cfg(feature = "devices")]
    #[test]
    fn a_failed_engine_autosave_is_reported_to_a_reading_client() {
        use soundcraft_engine::recovery::Keeper;
        let mut e = soundcraft_engine::Engine::default();
        e.execute("track.new", &serde_json::json!({"name": "Keys"})).unwrap();
        let root = std::env::temp_dir().join(format!("sc-mcp-kept-later-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // A file where the folder goes: nothing can be written there.
        let folder = root.join("Autosave");
        std::fs::write(&folder, b"").unwrap();
        e.recovery.folder = Some(folder.clone());
        e.recovery.keeper = Keeper::Commands;
        soundcraft_engine::recovery::keep_changes(&mut e);
        assert!(e.recovery.flush().is_err());
        let mut done = Ok(serde_json::json!({"problems": []}));
        report_recovery_error(&e, &mut done);
        let problems = done.unwrap()["problems"].to_string();
        assert!(problems.contains("could not be kept for later"), "{problems}");
        std::fs::remove_file(&folder).unwrap();
        soundcraft_engine::recovery::keep_changes(&mut e);
        assert!(e.recovery.flush().is_ok());
        drop(e);
        assert_eq!(soundcraft_engine::autosave::leftovers(&folder).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(feature = "devices")]
    #[test]
    fn a_take_from_before_the_client_left_is_kept_unless_it_was_saved() {
        use soundcraft_automation::Backend;
        use soundcraft_engine::recovery::Keeper;
        let root = std::env::temp_dir().join(format!("sc-mcp-earlier-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let autosaves = root.join("Autosave");
        let session = |save: bool| {
            let mut e = soundcraft_engine::Engine::default();
            e.recovery.folder = Some(autosaves.clone());
            e.recovery.keeper = Keeper::Commands;
            let mut h = soundcraft_automation::Headless::new(e).with_devices(Box::new(McpDevices { devices: Devices::default() }));
            h.call("engine.execute", serde_json::json!({"command": "track.new", "params": {"name": "Keys"}})).unwrap();
            if save {
                h.call("engine.execute", serde_json::json!({"command": "session.save", "params": {"path": root.join("song.scraft")}})).unwrap();
            }
            drop(h);
            soundcraft_engine::autosave::leftovers(&autosaves).len()
        };
        assert_eq!(session(true), 0);
        assert_eq!(session(false), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(feature = "devices")]
    #[test]
    fn a_confined_session_keeps_its_take_in_its_write_root_only() {
        use soundcraft_automation::Backend;
        use soundcraft_engine::autosave::AGENT_FOLDER;
        use soundcraft_engine::file_access::AutomationRoots;
        use soundcraft_engine::recovery::Keeper;
        let root = std::env::temp_dir().join(format!("sc-mcp-confined-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let app_dir = root.join("AppAutosave");
        let write_root = root.join("AgentWrite");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&write_root).unwrap();
        let roots = AutomationRoots::new(&[], &[write_root.as_path()]).unwrap();
        let mut e = soundcraft_engine::Engine::default();
        e.recovery.folder = Some(app_dir.clone());
        e.recovery.keeper = Keeper::Commands;
        let mut h =
            soundcraft_automation::Headless::new(e).with_devices(Box::new(McpDevices { devices: Devices::default() })).with_automation_roots(roots);
        h.call("engine.execute", serde_json::json!({"command": "track.new", "params": {"name": "Keys"}})).unwrap();
        drop(h);
        assert!(soundcraft_engine::autosave::leftovers(&app_dir).is_empty(), "must not write to app settings folder");
        assert_eq!(soundcraft_engine::autosave::leftovers(&write_root.join(AGENT_FOLDER)).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
