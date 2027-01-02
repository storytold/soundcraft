//! Agents in the open window: the shared agent link lets agents into this window.
//!
//! Who lets them in: with the suite's `AI-MCP` flag the ArtCraft Launcher's switch; without it
//! SoundCraft's own consent, *Let AI agents use this window* on the AI Agents page of Preferences (saved as
//! `connectAgents` beside the agent settings, off by default). The switch, the control
//! server, its token and the connection file `soundcraft-cli mcp` finds the window by are the
//! framework's (`craft_automation::agents::AgentSwitch` and `AgentLink`). SoundCraft supplies its
//! agent settings (saved by the desktop app, [`SETTINGS_COMMAND`]), runs the requests that arrive
//! through its own control methods ([`crate::control`]), and keeps them inside the agent folders:
//! the folders set on the AI Agents page of Preferences, or `Documents/ArtCraft/Agents/SoundCraft`
//! for an empty one ([`AgentScope`], made by the desktop app with the same folder checks a
//! headless agent session runs under).

use std::path::PathBuf;
use std::sync::Arc;

use craft_automation::agents::{AgentLink, AgentLinkStatus, AgentSettings, AgentSwitch, LinkProblem};
use craft_automation::control::ControlChannel;
use craft_control::agents::AgentFolders;
use craft_ui::runtime::windows::WindowHost;
use serde_json::{Value, json};
use soundcraft_engine::file_access::RootError;

use crate::control::{AgentScope, ControlRequest};

/// The UI command the AI Agents page runs to change the agent settings.
pub const SETTINGS_COMMAND: &str = "ui.agent_settings";

/// Saves the agent settings and the consent (`connectAgents`) where `soundcraft-cli mcp` reads
/// them; `Err` says why it couldn't.
pub type SaveFn = Box<dyn Fn(&AgentSettings, bool) -> Result<(), String>>;
/// The scope agent requests run in for these folders; `Err` when they can't be used.
pub type ScopeFn = Box<dyn Fn(&AgentFolders) -> Result<AgentScope, RootError>>;

/// The agents link of the open window.
pub struct Agents {
    /// The link; `None` while the launch options (`--control`) manage the control channel.
    link: Option<AgentLink>,
    /// The status shown while the launch options manage the control channel.
    launch: AgentLinkStatus,
    switch: AgentSwitch,
    /// SoundCraft's own consent (`connectAgents`), which counts only without the `AI-MCP` flag.
    connect_agents: bool,
    settings: AgentSettings,
    save: SaveFn,
    scope_for: ScopeFn,
    channel: Option<ControlChannel>,
    /// What agent requests may do now; `None` until the link runs.
    scope: Option<Arc<AgentScope>>,
    default_folder: Option<PathBuf>,
}

impl Agents {
    /// The link for the window, keeping its token and connection file in `settings_dir`, naming
    /// `app` (the version string) in the connection file, following `switch` (with the `AI-MCP`
    /// flag) or SoundCraft's own saved consent `connect_agents` (without it) with the saved
    /// `settings`; `save` stores them when the AI Agents page changes them, `scope_for` makes what
    /// agent requests may do with the agent folders.
    pub fn new(
        settings_dir: Option<PathBuf>,
        app: String,
        switch: AgentSwitch,
        connect_agents: bool,
        settings: AgentSettings,
        save: SaveFn,
        scope_for: ScopeFn,
    ) -> Self {
        Self {
            link: Some(AgentLink::new(settings_dir, app)),
            launch: AgentLinkStatus::default(),
            switch,
            connect_agents,
            settings,
            save,
            scope_for,
            channel: None,
            scope: None,
            default_folder: craft_control::agents::default_folder("SoundCraft"),
        }
    }

    /// The window was started with `--control port`: that channel stays as it is for the whole run
    /// and the AI Agents page says the launch options manage it.
    pub fn launched_with_control(mut self, port: u16) -> Self {
        self.link = None;
        self.launch.port = Some(port);
        self.launch.launch_flags = true;
        self
    }

    /// `default` replaces the default agent folder (tests).
    pub fn with_default_folder(mut self, default: Option<PathBuf>) -> Self {
        self.default_folder = default;
        self
    }

    /// The saved agent settings.
    pub fn settings(&self) -> &AgentSettings {
        &self.settings
    }

    /// SoundCraft's own saved consent (*Let AI agents use this window*), which counts only without the `AI-MCP`
    /// flag.
    pub fn connect_agents(&self) -> bool {
        self.connect_agents
    }

    /// Where the link stands, for the AI Agents page and `ui.agent_settings`.
    pub fn status(&self) -> &AgentLinkStatus {
        self.link.as_ref().map_or(&self.launch, AgentLink::status)
    }

    /// The suite's `AI-MCP` flag: the launcher's switch decides, and Preferences shows the page.
    pub fn mcp_flag(&self) -> bool {
        self.switch.mcp_flag()
    }

    /// Whether agents may use SoundCraft now: with the `AI-MCP` flag the launcher's switch,
    /// without it SoundCraft's own consent (*Let AI agents use this window*).
    pub fn allowed(&self) -> bool {
        self.switch.allows(self.connect_agents)
    }

    /// Whether the link lets agents into this window with the settings as they are.
    fn lets_in(&self) -> bool {
        self.link.is_some() && self.allowed() && self.settings.allow_agent_control
    }

    /// Saves `settings` and the consent `connect_agents`, and applies them on the next
    /// [`Self::sync`]. When they can't be saved, only what turns agents off applies.
    pub fn set(&mut self, settings: AgentSettings, connect_agents: bool) -> Result<(), String> {
        if let Err(e) = (self.save)(&settings, connect_agents) {
            let before = (self.connect_agents, self.settings.allow_agent_control);
            self.connect_agents &= connect_agents;
            self.settings.allow_agent_control &= settings.allow_agent_control;
            let turned_off = before != (self.connect_agents, self.settings.allow_agent_control);
            return Err(if turned_off && !self.lets_in() {
                format!("Agents can't use this window now, but may again after a restart, and `soundcraft-cli mcp` still reads the old setting: {e}")
            } else {
                e
            });
        }
        self.settings = settings;
        self.connect_agents = connect_agents;
        Ok(())
    }

    /// Brings the link in line with the switch and the settings: the control server starts, moves
    /// or stops, and the agent folders are opened again when they changed.
    pub fn sync(&mut self, host: &WindowHost) {
        let allowed = self.allowed();
        let Some(link) = self.link.as_mut() else { return };
        let update = link.sync(allowed.then_some(&self.settings), host);
        if update.stopped {
            self.channel = None;
        }
        if let Some(requests) = update.requests {
            self.channel = Some(ControlChannel::new(requests));
        }
        if !update.changed {
            return;
        }
        if link.status().port.is_none() {
            self.scope = None;
            return;
        }
        let folders = self.settings.folders_with(self.default_folder.as_deref());
        let scope = (self.scope_for)(&folders).or_else(|e| {
            link.note(LinkProblem::App(format!("Agents can't open or save files: {e}")));
            (self.scope_for)(&AgentFolders::default())
        });
        // Without a scope nothing an agent sends may run: the link stops taking requests.
        self.scope = scope.ok().map(Arc::new);
        if self.scope.is_none() {
            self.channel = None;
        }
    }

    /// The next agent request to run, with what it may do. Requests whose client stopped waiting
    /// are answered and skipped.
    pub fn next_request(&mut self) -> Option<ControlRequest> {
        let scope = self.scope.clone()?;
        let request = self.channel.as_mut()?.next_request()?;
        Some(ControlRequest::for_agent(request.method, request.params, request.reply, scope))
    }

    /// `ui.agent_settings`: without params, the settings and where the link stands; with params,
    /// saves those settings (`connectAgents`, `allowAgentControl`, `controlPort`, `readRoot`,
    /// `writeRoot`, `whenAppClosed`).
    pub fn command(&mut self, params: &Value) -> Result<Value, String> {
        let given = params.as_object().filter(|p| !p.is_empty());
        if let Some(given) = given {
            let mut next = serde_json::to_value(&self.settings).map_err(|e| e.to_string())?;
            let mut connect_agents = self.connect_agents;
            for (key, value) in given {
                if key == "connectAgents" {
                    connect_agents = value.as_bool().ok_or_else(|| format!("`{SETTINGS_COMMAND}`: `connectAgents` is true or false"))?;
                    continue;
                }
                if !matches!(key.as_str(), "allowAgentControl" | "controlPort" | "readRoot" | "writeRoot" | "whenAppClosed") {
                    return Err(format!(
                        "`{SETTINGS_COMMAND}`: unknown setting `{key}` (connectAgents, allowAgentControl, controlPort, readRoot, writeRoot, whenAppClosed)"
                    ));
                }
                next[key] = value.clone();
            }
            let next: AgentSettings = serde_json::from_value(next).map_err(|e| format!("`{SETTINGS_COMMAND}`: {e}"))?;
            self.set(next, connect_agents)?;
        }
        Ok(json!({
            "settings": self.settings,
            "connectAgents": self.connect_agents,
            "status": self.status(),
            "allowed": self.allowed(),
            "mcpFlag": self.mcp_flag(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_control::agents::CONNECTION_FILE;
    use soundcraft_engine::file_access::AutomationRoots;
    use std::path::Path;

    /// A fresh, empty folder for one test.
    fn folder(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sc-agents-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        ctx
    }

    fn no_folders(_: &AgentFolders) -> Result<AgentScope, RootError> {
        Ok(AgentScope { roots: AutomationRoots::none(), folders: json!({}) })
    }

    fn agents(dir: &Path, switch: AgentSwitch, scope_for: ScopeFn) -> Agents {
        let mut settings = AgentSettings::default();
        settings.control_port = 0;
        let agents = Agents::new(Some(dir.to_path_buf()), "SoundCraft test".into(), switch, false, settings, Box::new(|_, _| Ok(())), scope_for)
            .with_default_folder(Some(dir.join("Agents")));
        at_once(agents)
    }

    /// `agents` with the link's file work done when `sync` returns, not in a later pass.
    fn at_once(mut agents: Agents) -> Agents {
        agents.link = agents.link.take().map(|link| link.jobs(Arc::new(craft_host::InlineJobs)));
        agents
    }

    fn app() -> crate::SoundApp {
        crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default())
    }

    /// One logic tick, as the host runs it.
    fn tick(app: &mut crate::SoundApp, ctx: &egui::Context) {
        let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), ..Default::default() };
        let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx));
    }

    #[test]
    fn the_window_serves_agents_only_while_the_launcher_switch_names_it() {
        let ctx = context();
        let host = WindowHost::of(&ctx);
        let dir = folder("switch");
        let mut off = agents(&dir, AgentSwitch::fixed(true, false), Box::new(no_folders));
        off.sync(&host);
        assert!(off.status().port.is_none() && !dir.join(CONNECTION_FILE).exists(), "listening with the switch off");
        assert!(off.next_request().is_none());
        let mut on = agents(&dir, AgentSwitch::fixed(true, true), Box::new(no_folders));
        on.sync(&host);
        assert!(on.status().port.is_some(), "{:?}", on.status());
        assert!(dir.join(CONNECTION_FILE).exists(), "the CLI finds the window through the connection file");
        drop(on);
        assert!(!dir.join(CONNECTION_FILE).exists(), "a closed window leaves no connection file");
        let _ = std::fs::remove_dir_all(dir);
    }

    type Conn = (std::io::BufReader<std::net::TcpStream>, std::net::TcpStream);

    /// One line out, one line back.
    fn round_trip(conn: &mut Conn, request: Value) -> Value {
        use std::io::{BufRead, Write};
        writeln!(conn.1, "{request}").unwrap();
        let mut line = String::new();
        conn.0.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or(Value::Null)
    }

    /// A connection to the window's agents channel, signed in through the challenge handshake
    /// with `token`; `Err` with the refusal when the window doesn't accept the proof.
    fn signed_in(port: u16, token: &str) -> Result<Conn, Value> {
        use craft_automation::security::{self, ProofRole};
        let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(std::time::Duration::from_secs(20))).unwrap();
        let mut conn = (std::io::BufReader::new(stream.try_clone().unwrap()), stream);
        let client_nonce = security::generate_nonce().unwrap();
        let challenge = round_trip(&mut conn, json!({"id": 0, "method": security::CHALLENGE_METHOD, "params": {"clientNonce": client_nonce}}));
        let server_nonce = challenge["result"]["serverNonce"].as_str().unwrap().to_string();
        let proof = security::handshake_proof(token, ProofRole::Client, &client_nonce, &server_nonce).unwrap();
        let auth = round_trip(&mut conn, json!({"id": 0, "method": security::AUTH_METHOD, "params": {"proof": proof}}));
        if auth["ok"] == true { Ok(conn) } else { Err(auth) }
    }

    fn is_empty(dir: &Path) -> bool {
        std::fs::read_dir(dir).unwrap().next().is_none()
    }

    #[test]
    fn an_agent_reaches_the_window_only_with_its_token_and_only_inside_its_folders() {
        let ctx = context();
        let dir = folder("token");
        let (inside, outside) = (dir.join("Agents"), dir.join("elsewhere"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let scope_for: ScopeFn = Box::new(|folders: &AgentFolders| {
            let write: Vec<&Path> = folders.write.iter().map(PathBuf::as_path).collect();
            let roots = AutomationRoots::new(&write, &write)?.unwrap_or_else(AutomationRoots::none);
            Ok(AgentScope { roots, folders: json!({"write_folder": folders.write}) })
        });
        let mut app = app().with_agents(agents(&dir, AgentSwitch::fixed(true, true), scope_for));
        tick(&mut app, &ctx);
        let connection = craft_control::agents::read_connection(&dir).unwrap().expect("the window publishes where agents connect");
        let token = std::fs::read_to_string(dir.join(craft_control::agents::TOKEN_FILE)).unwrap().trim().to_string();

        let (save_in, save_out) = (inside.join("a.scraft"), outside.join("a.scraft"));
        let shot_out = outside.join("shot.png").to_string_lossy().into_owned();
        let (save_in_c, save_out_c) = (save_in.clone(), save_out.clone());
        let client = std::thread::spawn(move || {
            let port = connection.port;
            let stranger = signed_in(port, &craft_automation::security::generate_token().unwrap()).expect_err("a wrong token was accepted");
            let mut conn = signed_in(port, &token).expect("the window's own token was refused");
            let mut call = |method: &str, params: Value| round_trip(&mut conn, json!({"id": 1, "method": method, "params": params}));
            let save = |path: &PathBuf| json!({"command": "session.save", "params": {"path": path}});
            (
                stranger,
                call("engine.execute", save(&save_out_c)),
                call("engine.execute", save(&save_in_c)),
                call("ui.screenshot", json!({"path": shot_out})),
                call("agent.folders", json!({})),
                call("engine.execute", json!({"command": SETTINGS_COMMAND, "params": {"writeRoot": "/"}})),
            )
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !client.is_finished() && std::time::Instant::now() < deadline {
            tick(&mut app, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (stranger, outside_save, inside_save, shot, folders, settings) = client.join().unwrap();
        assert_eq!(stranger["ok"], false, "{stranger}");
        assert_eq!(outside_save["ok"], false, "saved outside the agent folder: {outside_save}");
        assert!(outside_save["error"].as_str().unwrap_or_default().contains("outside the write root"), "{outside_save}");
        assert_eq!(inside_save["ok"], true, "{inside_save}");
        assert!(!is_empty(&inside) && is_empty(&outside), "the save landed outside the agent folder");
        assert_eq!(shot["ok"], false, "a screenshot was let out of the agent folder: {shot}");
        assert!(folders["result"]["write_folder"].as_str().is_some_and(|f| f.ends_with("Agents")), "{folders}");
        assert_eq!(settings["ok"], false, "an agent changed its own folders: {settings}");
        // The person's own runs are not confined.
        assert!(app.run("session.save", json!({"path": save_out})).is_ok());
        let _ = save_in;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_the_person_changes_the_agent_settings() {
        let dir = folder("person");
        let mut app = app().with_agents(agents(&dir, AgentSwitch::fixed(true, true), Box::new(no_folders)));
        let change = json!({"writeRoot": dir});
        // Under an agent's folders (its request, or a click it queued on Preferences) the change is refused.
        let none = AutomationRoots::none();
        assert!(soundcraft_engine::file_access::confine(Some(&none), || app.run(SETTINGS_COMMAND, change.clone())).is_err());
        assert!(app.agents().unwrap().settings().write_root.is_empty());
        app.run(SETTINGS_COMMAND, change).unwrap();
        assert!(!app.agents().unwrap().settings().write_root.is_empty(), "the person's change was not saved");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn turning_agents_off_counts_at_once_when_it_cannot_be_saved() {
        let ctx = context();
        let host = WindowHost::of(&ctx);
        let dir = folder("unsaved");
        let window = |connect: bool, allow: bool| {
            let mut settings = AgentSettings::default();
            (settings.control_port, settings.allow_agent_control) = (0, allow);
            let read_only: SaveFn = Box::new(|_, _| Err("read-only".into()));
            let agents = Agents::new(
                Some(dir.clone()),
                "SoundCraft test".into(),
                AgentSwitch::fixed(false, false),
                connect,
                settings,
                read_only,
                Box::new(no_folders),
            )
            .with_default_folder(Some(dir.join("Agents")));
            at_once(agents)
        };
        for key in ["connectAgents", "allowAgentControl"] {
            let mut on = window(true, true);
            on.sync(&host);
            assert!(on.status().port.is_some(), "{:?}", on.status());
            let error = on.command(&json!({key: false, "writeRoot": "/elsewhere"})).unwrap_err();
            assert!(error.contains("after a restart") && error.contains("read-only"), "{error}");
            on.sync(&host);
            assert!(on.status().port.is_none() && !dir.join(CONNECTION_FILE).exists(), "{key} off still serves agents");
            assert!(on.settings().write_root.is_empty(), "a folder that wasn't saved is in force");
            // A failed save never lets agents in again.
            assert_eq!(on.command(&json!({key: true})).unwrap_err(), "read-only");
            on.sync(&host);
            assert!(on.status().port.is_none(), "{key} on let agents in without being saved");
            // With the other one already off, this one still comes back after a restart, and the error says so.
            let error = window(key == "connectAgents", key != "connectAgents").command(&json!({key: false})).unwrap_err();
            assert!(error.contains("after a restart"), "{key}: {error}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_control_request_lets_agents_in() {
        let ctx = context();
        let dir = folder("consent");
        let mut app = app().with_agents(agents(&dir, AgentSwitch::fixed(false, false), Box::new(no_folders)));
        let grant = |key: &str| json!({"command": SETTINGS_COMMAND, "params": {key: true}});
        for key in ["connectAgents", "allowAgentControl"] {
            // The person's own `--control` channel (no agent scope): any local program could send it.
            let (req, rx) = ControlRequest::new("engine.execute", grant(key));
            crate::control::run_request(&mut app, &ctx, &req);
            let reply = rx.try_recv().unwrap();
            assert_eq!(reply["ok"], false, "{key} changed over --control: {reply}");
            // An agent's request through the agent link.
            let (tx, rx) = std::sync::mpsc::channel();
            let scope = Arc::new(AgentScope { roots: AutomationRoots::none(), folders: json!({}) });
            let req = ControlRequest::for_agent("engine.execute".into(), grant(key), tx, scope);
            crate::control::run_request(&mut app, &ctx, &req);
            let reply = rx.try_recv().unwrap();
            assert_eq!(reply["ok"], false, "{key} changed by an agent: {reply}");
        }
        assert!(!app.agents().unwrap().connect_agents() && !app.agents().unwrap().allowed(), "a request let agents in");
        // The person's own change, from the page, is taken.
        app.run(SETTINGS_COMMAND, json!({"connectAgents": true})).unwrap();
        assert!(app.agents().unwrap().allowed(), "the person's Let AI agents use this window was not taken");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn queued_input_does_not_let_agents_in() {
        let ctx = context();
        let dir = folder("queued");
        let mut app = app().with_agents(agents(&dir, AgentSwitch::fixed(false, false), Box::new(no_folders)));
        // Input queued over `--control`, then over the agent link: until it is applied, a click on the
        // page's checkbox (which runs the command in the frame) is that input, not the person's.
        let (control, _control_rx) = ControlRequest::new("ui.text", json!({"text": "a"}));
        let (tx, _agent_rx) = std::sync::mpsc::channel();
        let scope = Arc::new(AgentScope { roots: AutomationRoots::none(), folders: json!({}) });
        let agent = ControlRequest::for_agent("ui.text".into(), json!({"text": "a"}), tx, scope);
        for req in [control, agent] {
            crate::control::run_request(&mut app, &ctx, &req);
            assert!(crate::control::gesture_pending(&app), "the input was not queued");
            for key in ["connectAgents", "allowAgentControl"] {
                assert!(app.run(SETTINGS_COMMAND, json!({key: true})).is_err(), "queued input changed {key}");
            }
            app.synthetic.clear();
            app.gesture_acks.clear();
            app.release_agent_input();
        }
        assert!(!app.agents().unwrap().connect_agents() && !app.agents().unwrap().allowed(), "queued input let agents in");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn input_an_agent_queues_stays_in_its_folders_until_it_is_applied() {
        let ctx = context();
        let mut app = app();
        let scope = Arc::new(AgentScope { roots: AutomationRoots::none(), folders: json!({}) });
        let (tx, _rx) = std::sync::mpsc::channel();
        let text = ControlRequest::for_agent("ui.text".into(), json!({"text": "a"}), tx, scope);
        crate::control::run_request(&mut app, &ctx, &text);
        assert!(app.agent_input_roots.is_some(), "the agent's typing would run outside its folders");
        app.release_agent_input();
        app.end_agent_input();
        assert!(app.agent_input_roots.is_some(), "released before the input was applied");
        app.synthetic.clear();
        app.gesture_acks.clear();
        app.end_agent_input();
        assert!(app.agent_input_roots.is_some(), "released before a UI pass saw the input");
        app.release_agent_input();
        assert!(app.agent_input_roots.is_some(), "a menu row the input picked would run outside the agent's folders");
        app.end_agent_input();
        assert!(app.agent_input_roots.is_none(), "the person's input stays confined after the agent's was applied");
    }

    /// A frame may take several UI passes: the folders still stay for the row the input picked, which runs at the start
    /// of the next frame, and go before that frame's own input.
    #[test]
    fn an_agents_folders_outlast_every_pass_of_the_frame_and_end_with_the_next() {
        let ctx = context();
        let mut app = app();
        let scope = Arc::new(AgentScope { roots: AutomationRoots::none(), folders: json!({}) });
        let (tx, _rx) = std::sync::mpsc::channel();
        let text = ControlRequest::for_agent("ui.text".into(), json!({"text": "a"}), tx, scope);
        crate::control::run_request(&mut app, &ctx, &text);
        app.synthetic.clear();
        app.gesture_acks.clear();
        app.release_agent_input();
        app.release_agent_input();
        assert!(app.agent_input_roots.is_some(), "a second pass released the folders before the picked row ran");
        app.before_input(&ctx, &egui::RawInput::default());
        assert!(app.agent_input_roots.is_none(), "the next frame's own input is still confined");
    }

    /// A window that never paints drops an agent's input when it expires: the folders go too, so the first thing the
    /// person does afterwards is not confined.
    #[test]
    fn an_agents_expired_input_leaves_no_folders_behind() {
        let ctx = context();
        let mut app = app();
        let scope = Arc::new(AgentScope { roots: AutomationRoots::none(), folders: json!({}) });
        let (tx, _rx) = std::sync::mpsc::channel();
        let text = ControlRequest::for_agent("ui.text".into(), json!({"text": "a"}), tx, scope);
        crate::control::run_request(&mut app, &ctx, &text);
        let now = app.clock_now();
        app.gesture_acks.iter_mut().for_each(|ack| ack.deadline = now);
        app.injected_acks.iter_mut().for_each(|ack| ack.deadline = now);
        app.raw_input_hook(&ctx, &mut egui::RawInput::default());
        app.before_input(&ctx, &egui::RawInput::default());
        assert!(app.agent_input_roots.is_none(), "expired input still confines the person's");
    }

    /// Between the pass that applied an agent's input and the next frame, no other request may run: it could replace
    /// the folders of the row that input picked.
    #[test]
    fn no_request_runs_before_the_row_an_agents_input_picked() {
        let ctx = context();
        let mut app = app();
        let (tx, rx) = std::sync::mpsc::channel();
        app.control_rx = Some(rx);
        app.agent_input_roots = Some(AutomationRoots::none());
        let (request, answer) = ControlRequest::new("ui.inspect", json!({}));
        tx.send(request).unwrap();
        crate::control::drain(&mut app, &ctx);
        assert!(answer.try_recv().is_err(), "a request ran between the pick and its row");
        app.before_input(&ctx, &egui::RawInput::default());
        crate::control::drain(&mut app, &ctx);
        assert!(answer.try_recv().is_ok(), "the request waits no longer than the next frame");
    }
}
