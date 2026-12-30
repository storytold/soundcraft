use super::args::McpArgs;
use super::devices::ClientInput;
use super::error::CliError;
use soundcraft_automation::agents::{self, LiveConfig};
use soundcraft_automation::{ControlTarget, Headless, Remote, mcp::Server};
use soundcraft_engine::Engine;
use soundcraft_engine::file_access::{self, AutomationRoots};
use soundcraft_engine::recovery::Keeper;
use std::io::Write;
use std::path::PathBuf;

/// What `mcp` serves.
struct Setup {
    connect: Option<ControlTarget>,
    demo: bool,
    roots: Option<std::sync::Arc<AutomationRoots>>,
    /// The app's settings folder plain `mcp` finds the open window through; `None` with
    /// --headless (or --demo or automation roots, which imply it) or when there is no settings
    /// folder.
    live: Option<PathBuf>,
}

/// Open the roots before the server starts: a folder that can't be opened must not leave the
/// server running unconfined.
fn setup(args: &McpArgs) -> Result<Setup, CliError> {
    let read: Vec<&std::path::Path> = args.automation.automation_read_root.iter().map(PathBuf::as_path).collect();
    let write: Vec<&std::path::Path> = args.automation.automation_write_root.iter().map(PathBuf::as_path).collect();
    let roots = AutomationRoots::new(&read, &write)?;
    // Explicit automation roots keep every call inside them, so they imply headless: the open
    // window keeps agents to its own agent folders, not to the command's roots. Who lets agents
    // into the window (the launcher's switch with the suite's `AI-MCP` flag, SoundCraft's own
    // Let AI agents use this window without it) is read before every call (`agents::allowed_now`).
    let headless = args.headless || args.demo || args.connect.is_some() || roots.is_some();
    let live = if headless { None } else { soundcraft_automation::profile::config_dir() };
    Ok(Setup { connect: args.connect.clone(), demo: args.demo, roots, live })
}

/// The note `--connect` prints: it still works for one release.
pub(crate) const CONNECT_DEPRECATED: &str = "soundcraft-cli: --connect is deprecated and will be removed in a later release: \
plain `soundcraft-cli mcp` works in the open SoundCraft window once it lets agents in (without the suite's AI-MCP flag, \
Settings › AI Agents › Let AI agents use this window; with it, the ArtCraft Launcher's Settings › AI agents switch)";

/// The app's autosave folder, which the window looks in for unsaved work when it starts.
fn autosaves() -> Option<PathBuf> {
    super::session::settings_dir().map(|dir| dir.join("Autosave"))
}

/// Serves on the process's real stdin and stdout; only the notes go to `err`.
pub(crate) fn mcp(args: &McpArgs, err: &mut dyn Write) -> Result<(), CliError> {
    let Setup { connect, demo, roots, live } = setup(args)?;
    let stdout = std::io::stdout();
    let served = if let Some(target) = connect {
        outln!(err, "{CONNECT_DEPRECATED}");
        let mut s = Server::new(Remote::control(&target, None));
        s.serve(std::io::stdin().lock(), stdout.lock())
    } else if let Some(config_dir) = live {
        // Every call looks for the open window first; a headless session on the way is confined
        // per call (to the agent folders while agents are let in), never the whole process.
        let mut cfg = LiveConfig::new(
            config_dir,
            Box::new(move || {
                // Nothing is read here: each command reads the marks under the per-call roots. The same settings
                // rules as without a window (none with SOUNDCRAFT_NO_PREFS; a Nightly CLI keeps them for the run unless
                // SOUNDCRAFT_CONFIG_DIR names a folder).
                let mut e = Engine::default();
                super::session::with_user_settings(&mut e);
                e.recovery.keeper = Keeper::Commands;
                Ok(Headless::new(e).with_devices(super::devices::for_mcp(autosaves())))
            }),
        );
        cfg.when_closed = args.when_closed;
        cfg.launch = agents::launcher();
        let mut s = Server::new(agents::live(cfg));
        s.serve(ClientInput::stdin().map_err(CliError::Serve)?, stdout.lock())
    } else {
        // `--demo` is the operator's own choice, made before the roots come into force.
        let mut e = if demo { soundcraft_engine::demo::demo_engine() } else { Engine::default() };
        // The marks are read and written per command, under the roots: roots that hold the
        // settings folder keep them, roots that leave it out keep them for this run only.
        super::session::with_user_settings(&mut e);
        // An agent's session can run for hours: a crash or a closed client must not lose its work.
        e.recovery.keeper = Keeper::Commands;
        // Confined to the roots, the process can't reach the app's folder.
        let folder = roots.as_ref().map_or_else(autosaves, |r| r.write_folders().next().map(|dir| dir.join("SoundCraft Autosave")));
        let mut h = Headless::new(e).with_devices(super::devices::for_mcp(folder));
        if let Some(roots) = roots {
            // Every thread of this process, not only the server's: nothing reaches past the roots.
            file_access::confine_process(roots.clone());
            outln!(err, "soundcraft-cli: files confined: {}", roots.describe());
            h = h.with_automation_roots(Some(roots));
        }
        let mut s = Server::new(h);
        s.serve(ClientInput::stdin().map_err(CliError::Serve)?, stdout.lock())
    };
    served.map_err(CliError::Serve)
}
