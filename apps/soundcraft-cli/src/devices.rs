//! The machine's audio and MIDI devices, for the commands that play, record or list them. Built
//! without the `devices` feature there are none, and those commands say they need the window.

#[cfg(feature = "devices")]
pub(crate) use soundcraft_playback::headless::Devices;
#[cfg(feature = "devices")]
use soundcraft_playback::headless::StopSwitch;
use std::io::{BufReader, Read};
#[cfg(feature = "devices")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "devices")]
use std::sync::{LazyLock, OnceLock};

/// Ends what this process plays or records.
#[cfg(feature = "devices")]
static STOP: LazyLock<StopSwitch> = LazyLock::new(StopSwitch::default);
/// Whether an MCP client gives the commands. Its take has no `--save` to go to, so [`keep`] saves it.
#[cfg(feature = "devices")]
static SERVES: AtomicBool = AtomicBool::new(false);
/// Ends what the MCP client sends, as if it had left ([`ClientInput::new`]).
#[cfg(feature = "devices")]
static END_INPUT: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Make Ctrl+C, and a request to end this process, act as Stop while a command plays or records.
/// `run` and `script` then go on, so the take is saved; a second Ctrl+C ends the program at once.
/// While nothing runs they end it as before.
pub fn stop_on_ctrl_c() {
    #[cfg(feature = "devices")]
    if let Err(e) = ctrlc::set_handler(|| {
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
    }) {
        log::warn!("Ctrl+C will end the program without saving a take: {e}");
    }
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

/// Autosave the session with a take whose client is gone, so that the window offers it when it
/// starts. `folder` holds the autosaves.
#[cfg(feature = "devices")]
fn keep(e: &soundcraft_engine::Engine, folder: Option<&Path>) -> Result<(), String> {
    let folder = folder.ok_or("this run keeps no settings, so there is no folder for it")?;
    let saver = soundcraft_engine::autosave::Autosaver::new(folder.to_owned());
    saver.write(e.session_arc(), e.path.clone(), None);
    saver.flush().map_err(|e| e.to_string())
}

/// The devices for `run` and `script`.
pub(crate) fn new() -> Devices {
    #[cfg(feature = "devices")]
    return Devices::default().stopped_by(STOP.clone());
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

/// The devices as headless MCP runs them. A take the client left without saving is kept in
/// `folder`, with the window's autosaves.
pub(crate) fn for_mcp(folder: Option<PathBuf>) -> Box<dyn soundcraft_automation::DeviceCommands> {
    #[cfg(feature = "devices")]
    {
        SERVES.store(true, Ordering::Release);
        Box::new(McpDevices { devices: new().at_most(MCP_SECONDS), folder, took: false })
    }
    #[cfg(not(feature = "devices"))]
    {
        let _ = folder;
        Box::new(new())
    }
}

#[cfg(not(feature = "devices"))]
impl soundcraft_automation::DeviceCommands for Devices {
    fn execute(&mut self, _: &mut soundcraft_engine::Engine, _: &str, _: &serde_json::Value) -> Option<Result<serde_json::Value, String>> {
        None
    }
}

#[cfg(feature = "devices")]
struct McpDevices {
    devices: Devices,
    folder: Option<PathBuf>,
    /// The session got a take that [`keep`] has not written.
    took: bool,
}

#[cfg(feature = "devices")]
impl McpDevices {
    /// Keep a take that wasn't saved. When that fails, the session's end tries again.
    fn keep_take(&mut self, e: &soundcraft_engine::Engine) -> Result<(), String> {
        if self.took && e.is_dirty() {
            keep(e, self.folder.as_deref()).map_err(|why| format!("the take is not saved and could not be kept for later: {why}"))?;
        }
        self.took = false;
        Ok(())
    }
}

#[cfg(feature = "devices")]
impl soundcraft_automation::DeviceCommands for McpDevices {
    fn execute(&mut self, e: &mut soundcraft_engine::Engine, id: &str, p: &serde_json::Value) -> Option<Result<serde_json::Value, String>> {
        let mut done = self.devices.execute(e, id, p)?.map_err(|e| e.to_string());
        self.took |= id == "transport.record" && done.as_ref().is_ok_and(|r| r["clips"].as_array().is_some_and(|c| !c.is_empty()));
        // Not only when the session ends: a client may still read this answer.
        if STOP.is_closed()
            && let Err(why) = self.keep_take(e)
        {
            match &mut done {
                Ok(r) => {
                    if let Some(problems) = r["problems"].as_array_mut() {
                        problems.push(why.into());
                    }
                }
                Err(said) => *said = format!("{said}; {why}"),
            }
        }
        Some(done)
    }

    /// A take from before the client left, or one whose answer it never read.
    fn session_ends(&mut self, e: &soundcraft_engine::Engine) {
        if let Err(why) = self.keep_take(e) {
            log::error!("{why}");
        }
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
    fn the_take_of_a_client_that_left_is_offered_for_recovery() {
        let root = std::env::temp_dir().join(format!("sc-mcp-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut e = soundcraft_engine::Engine::default();
        e.execute("track.new", &serde_json::json!({"name": "Keys"})).unwrap();
        keep(&e, Some(&root)).unwrap();
        let left = soundcraft_engine::autosave::leftovers(&root);
        let mut back = soundcraft_engine::Engine::default();
        soundcraft_engine::autosave::recover(&mut back, &left[0]).unwrap();
        assert_eq!(back.session().tracks[0].name, "Keys");
        assert!(keep(&e, None).is_err());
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
    fn a_take_that_cannot_be_kept_is_tried_again() {
        let mut e = soundcraft_engine::Engine::default();
        e.execute("track.new", &serde_json::json!({"name": "Keys"})).unwrap();
        let root = std::env::temp_dir().join(format!("sc-mcp-kept-later-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // A file where the folder goes: nothing can be written there.
        let folder = root.join("Autosave");
        std::fs::write(&folder, b"").unwrap();
        let mut devices = McpDevices { devices: Devices::default(), folder: Some(folder.clone()), took: true };
        assert!(devices.keep_take(&e).is_err());
        std::fs::remove_file(&folder).unwrap();
        devices.keep_take(&e).unwrap();
        assert_eq!(soundcraft_engine::autosave::leftovers(&folder).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(feature = "devices")]
    #[test]
    fn a_take_from_before_the_client_left_is_kept_unless_it_was_saved() {
        let root = std::env::temp_dir().join(format!("sc-mcp-earlier-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let autosaves = root.join("Autosave");
        let session = |save: bool| {
            let mut e = soundcraft_engine::Engine::default();
            e.execute("track.new", &serde_json::json!({"name": "Keys"})).unwrap();
            if save {
                e.execute("session.save", &serde_json::json!({"path": root.join("song.scraft")})).unwrap();
            }
            let devices = McpDevices { devices: Devices::default(), folder: Some(autosaves.clone()), took: true };
            drop(soundcraft_automation::Headless::new(e).with_devices(Box::new(devices)));
            soundcraft_engine::autosave::leftovers(&autosaves).len()
        };
        assert_eq!(session(true), 0);
        assert_eq!(session(false), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
