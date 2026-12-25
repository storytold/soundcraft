//! Agents in the open window: SoundCraft's side of the shared agent link.
//!
//! While agents may use SoundCraft, the desktop app serves them on loopback and publishes where in
//! its settings folder (`craft_automation::agents::AgentLink`). Who lets them in: with the suite's
//! `AI-MCP` flag the ArtCraft Launcher's *Settings › AI agents* switch; without it *Let AI agents use this window*
//! on SoundCraft's *Preferences › AI Agents* ([`read_agents`]). Plain `soundcraft-cli mcp`
//! reads that file before every tool call ([`live`], over the shared `craft_control::agents::Live`),
//! so an MCP client's configuration holds no port and no token, and the app may start, quit or
//! move to another port while the client stays connected. SoundCraft writes no MCP client
//! configuration; the launcher adds it to clients, or the person registers `soundcraft-cli mcp`.
//!
//! What is SoundCraft's here: its launcher id, its consent, its agent settings file
//! ([`SETTINGS_FILE`], which the app writes and the CLI reads), the folders a session is confined
//! to ([`roots_for`]) and the `agent_folders` answer ([`folders_answer`]).

use std::cell::{RefCell, RefMut};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use craft_control::agents::{self as shared, AgentFolders, AgentSettings, Consent, HeadlessFolders, Route};
pub use craft_control::agents::{WhenAppClosed, mcp_flag};
use serde_json::{Value, json};
use soundcraft_engine::file_access::{self, AutomationRoots};

use crate::{Backend, Headless, Remote};

/// The id the ArtCraft Launcher's app list names SoundCraft by (its catalog id).
pub const LAUNCHER_APP_ID: &str = "soundcraft";
/// The app's name in messages and its default agent folder (`Documents/ArtCraft/Agents/SoundCraft`).
pub const APP_NAME: &str = "Orion-Studio";
/// The desktop app's file name beside the CLI (without `.exe`).
pub const APP_EXE: &str = "soundcraft";
/// The agent settings in the settings folder: `{"controlPort", "readRoot", "writeRoot",
/// "whenAppClosed", "allowAgentControl"}` (`craft_control::agents::AgentSettings`). The app writes it
/// when they change, so `soundcraft-cli mcp` reads the current choice before every tool call.
pub const SETTINGS_FILE: &str = "agents.json";
/// The control method the `agent_folders` tool calls.
pub const FOLDERS_METHOD: &str = "agent.folders";

/// The largest settings file read; the settings are a few short strings.
const MAX_SETTINGS_FILE: u64 = 64 * 1024;

/// SoundCraft's own consent in [`SETTINGS_FILE`], beside the shared settings: without the suite's
/// `AI-MCP` flag, agents may use the open window ([`read_agents`]).
pub const CONNECT_AGENTS: &str = "connectAgents";

/// The saved settings file as a JSON object; `None` when nothing is saved or it can't be read.
fn read_saved(dir: &Path) -> Option<serde_json::Map<String, Value>> {
    // The app's own file: read whatever folders an agent request is confined to.
    let text = file_access::unconfined(|| {
        let file = std::fs::File::open(dir.join(SETTINGS_FILE)).ok()?;
        let mut text = String::new();
        file.take(MAX_SETTINGS_FILE + 1).read_to_string(&mut text).ok()?;
        (text.len() as u64 <= MAX_SETTINGS_FILE).then_some(text)
    })?;
    match serde_json::from_str::<Value>(&text).ok()? {
        Value::Object(saved) => Some(saved),
        _ => None,
    }
}

/// The agent settings saved in `dir`; the defaults when nothing is saved or the file can't be
/// read, so neither the app nor the CLI fails over them. One bad value resets only itself.
pub fn read_settings(dir: &Path) -> AgentSettings {
    read_agents(dir).0
}

/// The agent settings ([`read_settings`]) and SoundCraft's own consent ([`CONNECT_AGENTS`], as
/// PhotoCraft's `integrations.connectAgents`) saved in `dir`, both from one read of the file, so a
/// save that lands between two reads can't pair one file's settings with another's consent. The
/// consent is off by default: off when the key is missing (also in a file saved before it
/// existed, whatever Control Port it names) and off for a value that isn't `true`/`false`.
pub fn read_agents(dir: &Path) -> (AgentSettings, bool) {
    let Some(saved) = read_saved(dir) else { return (AgentSettings::default(), false) };
    let connect_agents = saved.get(CONNECT_AGENTS).and_then(Value::as_bool).unwrap_or(false);
    let mut settings = AgentSettings::default();
    for (key, value) in saved {
        let mut one = serde_json::to_value(&settings).unwrap_or_default();
        if let Some(o) = one.as_object_mut()
            && o.contains_key(&key)
        {
            o.insert(key, value);
            if let Ok(next) = serde_json::from_value(one) {
                settings = next;
            }
        }
    }
    (settings, connect_agents)
}

/// Saves `settings` and the consent `connect_agents` ([`CONNECT_AGENTS`]) in `dir` (created when
/// missing), replacing the file in one step so a `soundcraft-cli mcp` reading it at the same time
/// sees the old or the new settings, never half.
pub fn write_settings(dir: &Path, settings: &AgentSettings, connect_agents: bool) -> Result<(), String> {
    let mut saved = serde_json::to_value(settings).map_err(|e| e.to_string())?;
    if let Some(o) = saved.as_object_mut() {
        o.insert(CONNECT_AGENTS.into(), Value::Bool(connect_agents));
    }
    let text = serde_json::to_vec_pretty(&saved).map_err(|e| e.to_string())?;
    // The app's own file: written whatever folders an agent request is confined to.
    file_access::unconfined(|| {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let file = dir.join(SETTINGS_FILE);
        soundcraft_engine::io::replace_file(&file.with_extension("json.tmp"), &file, &text).map_err(|e| e.to_string())
    })
}

/// Whether the person lets agents use SoundCraft now: with the suite's `AI-MCP` flag only the
/// ArtCraft Launcher's switch decides; without it SoundCraft's own consent `connect_agents`
/// ([`read_agents`]). Allow Agent Control off still refuses agents either way.
pub fn allowed_now(connect_agents: bool) -> bool {
    shared::agents_allowed(shared::mcp_flag(), shared::launcher_allows(LAUNCHER_APP_ID), connect_agents)
}

/// What a session with these folders may read and write: the read folder, and the write folder,
/// which may be read too. No folder at all grants nothing ([`AutomationRoots::none`]), never
/// everything. Nothing may be written in the settings folder `settings` (the agent settings
/// there choose these folders), even when a write folder holds it.
pub fn roots_for(folders: &AgentFolders, settings: Option<&Path>) -> Result<Arc<AutomationRoots>, file_access::RootError> {
    let read: Vec<&Path> = folders.read.iter().chain(folders.write.iter()).map(PathBuf::as_path).collect();
    let write: Vec<&Path> = folders.write.iter().map(PathBuf::as_path).collect();
    let roots = AutomationRoots::new(&read, &write)?.unwrap_or_else(AutomationRoots::none);
    Ok(guarded(roots, settings))
}

/// `roots`, with nothing writable in the settings folder `settings`.
fn guarded(roots: Arc<AutomationRoots>, settings: Option<&Path>) -> Arc<AutomationRoots> {
    match settings {
        Some(dir) => AutomationRoots::denying_writes_in(&roots, dir),
        None => roots,
    }
}

/// The `agent_folders` answer for a session confined to `roots`, or for one that isn't (`None`:
/// started without automation roots, or the person's own `--control` channel), which says so
/// rather than claim it has no folder.
pub fn folders_answer(roots: Option<&AutomationRoots>) -> Value {
    match roots {
        Some(r) => {
            let mut folders = AgentFolders::default();
            // The write folder is also a read root (see `roots_for`): the first read root is the
            // person's read folder.
            folders.read = r.read_folders().next().map(Path::to_path_buf);
            folders.write = r.write_folders().next().map(Path::to_path_buf);
            let mut answer = shared::folders_answer(&folders);
            // Several roots of a kind (repeated `--automation-*-root` flags): list them all, beside
            // the shared single fields.
            for (key, list) in [("read_folders", r.read_folders().collect::<Vec<_>>()), ("write_folders", r.write_folders().collect())] {
                if list.len() > 1
                    && let Some(o) = answer.as_object_mut()
                {
                    o.insert(key.into(), json!(list));
                }
            }
            answer
        }
        None => json!({
            "read_folder": null,
            "write_folder": null,
            "unrestricted": true,
            "note": "This session was started without automation roots: its file commands open and save wherever the user can.",
        }),
    }
}

/// Starts the desktop app beside this executable (`soundcraft-cli` and `soundcraft` ship
/// together); `None` when this install has none.
pub fn launcher() -> Option<shared::LaunchFn> {
    let cli = std::env::current_exe().ok()?;
    shared::launcher(&cli, APP_EXE)
}

/// Makes a fresh headless session, with the CLI's own options applied.
pub type HeadlessFn = Box<dyn Fn() -> Result<Headless, String> + Send + Sync>;

/// What plain `soundcraft-cli mcp` needs to find the window.
pub struct LiveConfig {
    /// The app's settings folder: connection file, token file and agent settings.
    pub config_dir: PathBuf,
    /// Overrides the app's closed-app choice (`--when-closed`).
    pub when_closed: Option<WhenAppClosed>,
    /// The command's folders (`--automation-read-root`, `--automation-write-root`).
    pub read_roots: Vec<PathBuf>,
    pub write_root: Option<PathBuf>,
    /// All the command's roots, opened: a headless session on the command's folders uses them,
    /// so a second write root given to the command still counts.
    pub command_roots: Option<Arc<AutomationRoots>>,
    /// Starts the app; `None` when this install can't.
    pub launch: Option<shared::LaunchFn>,
    pub launch_timeout: Duration,
    /// Whether agents may use the app now, given its saved consent ([`allowed_now`]); tests replace it.
    pub allowed: fn(bool) -> bool,
    /// The default agent folder for an empty folder setting; tests replace it.
    pub default_folder: Option<PathBuf>,
    /// Makes each new headless session.
    pub headless: HeadlessFn,
}

impl LiveConfig {
    /// The settings in `config_dir`, the launcher's switch, the default agent folder.
    pub fn new(config_dir: PathBuf, headless: HeadlessFn) -> Self {
        Self {
            config_dir,
            when_closed: None,
            read_roots: vec![],
            write_root: None,
            command_roots: None,
            launch: None,
            launch_timeout: shared::LAUNCH_TIMEOUT,
            allowed: allowed_now,
            default_folder: shared::default_folder(APP_NAME),
            headless,
        }
    }
}

/// A route's backend, whichever call used it last (the server runs one call at a time).
type Shared = Rc<RefCell<Box<dyn Backend>>>;

/// Plain `soundcraft-cli mcp`: every call goes to the open window while the person lets agents
/// use it, otherwise to a headless session; a closed app follows the closed-app choice. The lookup
/// is the shared `craft_control::agents::Live`; a session that went headless stays headless.
pub struct Live {
    live: shared::Live<Shared, Shared>,
}

/// Builds plain `mcp`'s backend from `cfg`.
pub fn live(cfg: LiveConfig) -> Live {
    let LiveConfig { config_dir, when_closed, read_roots, write_root, command_roots, launch, launch_timeout, allowed, default_folder, headless } =
        cfg;
    let consent = move |dir: &Path| {
        let (settings, connect_agents) = read_agents(dir);
        Consent::new(allowed(connect_agents), settings)
    };
    let connect = |w: &shared::Window| -> Result<Shared, String> {
        // Signs in now, so a listener that can't prove it holds the token is never used.
        let remote = Remote::agents(w.port, w.token.clone()).map_err(|e| e.to_string())?;
        Ok(Rc::new(RefCell::new(Box::new(remote) as Box<dyn Backend>)))
    };
    let settings_dir = config_dir.clone();
    let (command_read, command_write) = (read_roots.clone(), write_root.clone());
    let make_headless = move |folders: &HeadlessFolders| -> Result<Shared, String> {
        let session = headless()?;
        // The write folder is read too, as in the window (`roots_for`): the agent reopens what it saved.
        let read: Vec<&Path> = folders.read.iter().chain(folders.write.iter()).map(PathBuf::as_path).collect();
        let write: Vec<&Path> = folders.write.iter().map(PathBuf::as_path).collect();
        let commands_own = folders.read == command_read && folders.write == command_write;
        let opened = match command_roots.as_ref().filter(|_| commands_own) {
            Some(roots) => Some(roots.clone()),
            None => AutomationRoots::new(&read, &write).map_err(|e| e.to_string())?,
        };
        let let_in = || {
            let (settings, connect_agents) = read_agents(&settings_dir);
            allowed(connect_agents) && settings.allow_agent_control
        };
        let roots = match opened {
            Some(roots) => Some(roots),
            // No folder at all. With agents let in, that is an agent folder that couldn't be made:
            // nothing may be opened or saved. Only with agents not let in does the session keep
            // `mcp`'s old unconfined behaviour without automation roots.
            None if let_in() => Some(AutomationRoots::none()),
            None => None,
        };
        let roots = roots.map(|roots| guarded(roots, Some(&settings_dir)));
        let session = session.with_automation_roots(roots).without_window();
        Ok(Rc::new(RefCell::new(Box::new(session) as Box<dyn Backend>)))
    };
    let mut shared_cfg = shared::LiveConfig::new(APP_NAME, config_dir, consent, connect, make_headless);
    shared_cfg.when_closed = when_closed;
    shared_cfg.read_roots = read_roots;
    shared_cfg.write_root = write_root;
    shared_cfg.launch = launch;
    shared_cfg.launch_timeout = launch_timeout;
    shared_cfg.default_folder = default_folder;
    Live { live: shared::Live::new(shared_cfg) }
}

impl Live {
    /// The backend this call goes to.
    fn route(&self) -> Result<Shared, String> {
        Ok(match self.live.resolve()? {
            Route::Window(w) => w,
            Route::Headless(h) => h,
        })
    }
}

fn lock(shared: &Shared) -> RefMut<'_, Box<dyn Backend>> {
    shared.borrow_mut()
}

impl Backend for Live {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let route = self.route()?;
        lock(&route).call(method, params)
    }

    /// The open window may answer the window's tools; a headless route says it has no window.
    fn has_ui(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        match self.live.current() {
            Some(Route::Window(w)) => lock(&w).describe(),
            Some(Route::Headless(h)) => lock(&h).describe(),
            None => format!("the open {APP_NAME} window while it lets agents in, otherwise headless"),
        }
    }
}
