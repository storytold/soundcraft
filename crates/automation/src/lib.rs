//! Agent control for SoundCraft.
//!
//! - [`Backend`]: something that answers control-protocol methods (`engine.execute`,
//!   `session.inspect`, `ui.*`…). [`Headless`] runs an in-process engine; [`Remote`] talks to a
//!   running app's `--control` port ([`Remote::control`], signed in with the run's token), or the agents channel of the open window ([`Remote::agents`]).
//! - [`agents::Live`]: plain `soundcraft-cli mcp`. Before every call it looks for the open window
//!   that lets agents in (its own Let AI agents use this window setting, or the ArtCraft Launcher's switch with the suite's
//!   `AI-MCP` flag), and otherwise uses a [`Headless`] engine.
//! - [`mcp::Server`]: a Model Context Protocol server over stdio (newline-delimited JSON-RPC 2.0)
//!   exposing SoundCraft as tools and resources.
//! - [`args`]: the control and automation launch flags and their environment variables, as clap
//!   types.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(not(target_arch = "wasm32"))]
pub mod agents;
#[cfg(not(target_arch = "wasm32"))]
pub mod args;
#[cfg(not(target_arch = "wasm32"))]
pub mod control_token;
pub mod mcp;
#[cfg(not(target_arch = "wasm32"))]
pub mod profile;

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::file_access::{self, AutomationRoots};
use std::fmt;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

/// Answers control-protocol methods.
pub trait Backend {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String>;
    /// True when a UI is attached (screenshots, clicks).
    fn has_ui(&self) -> bool;
    fn describe(&self) -> String;
}

/// Runs the commands that need the machine's audio and MIDI devices for a [`Headless`] engine.
pub trait DeviceCommands {
    /// `None` for a command that needs no devices.
    fn execute(&mut self, e: &mut Engine, id: &str, p: &Value) -> Option<Result<Value, String>>;

    /// The session is over, as its client is gone: the last chance to keep what `e` holds.
    fn session_ends(&mut self, _e: &Engine) {}
}

/// An in-process engine (no UI).
pub struct Headless {
    pub engine: Engine,
    devices: Option<Box<dyn DeviceCommands>>,
    roots: Option<Arc<AutomationRoots>>,
    /// Plain `soundcraft-cli mcp` went headless: a method that needs the window says there is none
    /// here rather than how to start one by hand.
    no_window: bool,
}

/// What a `ui.*` method answers headless.
const NEEDS_APP: &str = "needs the open SoundCraft window: open SoundCraft, let agents in (without the suite's AI-MCP \
flag, Let AI agents use this window and Allow Agent Control on Settings › AI Agents; with it, the ArtCraft Launcher's \
Settings › AI agents switch), then run plain `soundcraft-cli mcp`";
/// The same for plain `mcp`'s headless session, which looked for the window and found none.
const NO_WINDOW: &str = "needs the open SoundCraft window, and this session has none: open SoundCraft and let agents \
in (without the suite's AI-MCP flag, Let AI agents use this window and Allow Agent Control on Settings › AI Agents; \
with it, the ArtCraft Launcher's Settings › AI agents switch), then restart the MCP session, or start `soundcraft-cli mcp --when-closed launch`";

impl Headless {
    pub fn new(engine: Engine) -> Self {
        Headless { engine, devices: None, roots: None, no_window: false }
    }

    /// Give the session the machine's audio and MIDI devices. Without them the commands that play
    /// or record say they need the window.
    pub fn with_devices(mut self, devices: Box<dyn DeviceCommands>) -> Self {
        self.devices = Some(devices);
        self
    }

    /// Plain `mcp`'s headless session: the window's methods say this session has none.
    pub fn without_window(mut self) -> Self {
        self.no_window = true;
        self
    }

    /// Confine every file the session's commands read and write to `roots`
    /// (`soundcraft-cli mcp --automation-read-root … --automation-write-root …`).
    pub fn with_automation_roots(mut self, roots: Option<Arc<AutomationRoots>>) -> Self {
        self.roots = roots;
        self
    }

    fn answer(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "engine.execute" | "command" => {
                let id = params.get("command").or_else(|| params.get("id")).and_then(Value::as_str).ok_or("`command` required")?;
                let none = json!({});
                if let Some(done) = self.devices.as_mut().and_then(|d| d.execute(&mut self.engine, id, params.get("params").unwrap_or(&none))) {
                    return done;
                }
                if soundcraft_engine::cmd::needs_window(id) {
                    return Err(format!("`{id}` {}", if self.no_window { NO_WINDOW } else { NEEDS_APP }));
                }
                let p = params.get("params").cloned().unwrap_or(json!({}));
                let r = self.engine.execute(id, &p).map_err(|e| e.to_string());
                // Headless has no audio engine: drop transport requests but keep the playhead.
                self.engine.transport_requests.clear();
                r
            }
            "engine.commands" => self.engine.execute("engine.commands", &params).map_err(|e| e.to_string()),
            "engine.parity" => Ok(soundcraft_engine::catalog::parity_json()),
            "session.inspect" | "document.inspect" => {
                Ok(soundcraft_engine::inspect::session(&self.engine, params.get("detail").and_then(Value::as_str) == Some("full")))
            }
            #[cfg(not(target_arch = "wasm32"))]
            agents::FOLDERS_METHOD => Ok(agents::folders_answer(self.roots.as_deref())),
            m if m.starts_with("ui.") => Err(format!("`{m}` {}", if self.no_window { NO_WINDOW } else { NEEDS_APP })),
            other => Err(format!("unknown method `{other}`")),
        }
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        if let Some(devices) = &mut self.devices {
            devices.session_ends(&self.engine);
        }
    }
}

impl Backend for Headless {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let roots = self.roots.clone();
        file_access::confine(roots.as_ref(), || {
            self.engine.recovery.check();
            let answer = self.answer(method, params);
            soundcraft_engine::recovery::keep_changes(&mut self.engine);
            answer
        })
    }
    fn has_ui(&self) -> bool {
        false
    }
    fn describe(&self) -> String {
        match &self.roots {
            Some(roots) => format!("headless engine, session `{}`, files: {}", self.engine.session().name, roots.describe()),
            None => format!("headless engine, session `{}`", self.engine.session().name),
        }
    }
}

/// Where a running app's control channel listens: what `soundcraft-cli app --port`,
/// `soundcraft-cli mcp --connect`, `soundcraft --control` and SOUNDCRAFT_CONTROL_PORT give, parsed
/// once (`args::control_target`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlTarget {
    /// As given: a name, an IPv4 address, or an IPv6 address in brackets (`[::1]`). `None`:
    /// 127.0.0.1.
    pub host: Option<String>,
    pub port: u16,
}

impl ControlTarget {
    /// Can the desktop app's control server, which listens on 127.0.0.1 only, serve this target?
    /// True for no host, `127.0.0.1` and `localhost`; `[::1]` is another address.
    pub fn is_loopback(&self) -> bool {
        self.host.as_deref().is_none_or(|host| ["127.0.0.1", "localhost"].contains(&host))
    }
}

/// `host:port`, as a socket address is written.
impl fmt::Display for ControlTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host.as_deref().unwrap_or("127.0.0.1"), self.port)
    }
}

/// Why a [`Remote`] request failed.
#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    /// The host name didn't resolve.
    #[error("{addr}: {source}")]
    Resolve { addr: String, source: io::Error },
    #[error("cannot reach SoundCraft at {addr}: no addresses found")]
    NoAddress { addr: String },
    #[error("cannot reach SoundCraft at {addr}: {source}")]
    Unreachable { addr: String, source: io::Error },
    /// Reading or writing the connection failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The app closed the connection before it replied.
    #[error("connection closed")]
    Closed,
    /// The reply isn't JSON.
    #[error(transparent)]
    Reply(#[from] serde_json::Error),
    /// The app's reply to a request it refused.
    #[error("{0}")]
    App(String),
    /// The connection was lost after a request that changes state went out: it isn't repeated,
    /// since the app may already have executed it.
    #[error("{source}; `{method}` may or may not have been executed, check the session before repeating it")]
    Unconfirmed { method: String, source: Box<RemoteError> },
    /// The reply answers another request, so it isn't returned.
    #[error("the reply does not answer this request (its id is {got}, not {expected})")]
    OutOfStep { expected: u64, got: String },
    /// The request is longer than the agents channel accepts; it wasn't sent.
    #[error("the request is larger than the {max} bytes the SoundCraft window accepts from agents; nothing was sent: split it into smaller calls")]
    TooLarge { max: usize },
    /// The challenge sign-in failed, or there is no token to sign in with; the request wasn't sent.
    #[error("{0}")]
    SignIn(String),
}

impl RemoteError {
    /// The connection went away, or what it carries next can't be trusted (no reply in time, a
    /// reply that isn't JSON or answers another request): it is dropped, and a fresh one may succeed.
    fn is_lost_connection(&self) -> bool {
        match self {
            RemoteError::Closed | RemoteError::Reply(_) | RemoteError::OutOfStep { .. } => true,
            RemoteError::Io(e) => matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    // A read that timed out: `TimedOut` on Windows, `WouldBlock` on Unix.
                    | io::ErrorKind::TimedOut
                    | io::ErrorKind::WouldBlock
                    // A reply that isn't UTF-8: `read_line` fails before there is JSON to parse.
                    | io::ErrorKind::InvalidData
            ),
            _ => false,
        }
    }
}

type Connection = (TcpStream, BufReader<TcpStream>);

/// A TCP client for a running app's control channel.
pub struct Remote {
    /// The target as `host:port`, for connecting and for messages.
    addr: String,
    conn: Option<Connection>,
    next_id: u64,
    /// How long a request waits for its reply.
    read_timeout: Duration,
    /// The token the connection signs in with: the agents channel's, or a `--control` run's
    /// ([`control_token`]).
    token: Option<String>,
    /// The longest request line the app accepts; `None`: the app's own limit decides.
    max_request: Option<usize>,
    /// The `--control` port whose run's token each new connection signs in with ([`Self::control`]).
    #[cfg(not(target_arch = "wasm32"))]
    control_port: Option<u16>,
    /// The file that holds that token, when the person named one (`--token-file`).
    #[cfg(not(target_arch = "wasm32"))]
    control_token_file: Option<std::path::PathBuf>,
    /// When the app last answered on the open connection: a `--control` connection idle for long
    /// enough is dropped, as the app closes it without telling us.
    #[cfg(not(target_arch = "wasm32"))]
    last_reply: Option<std::time::Instant>,
}

/// The app answers within 90 s (it replies `timeout` itself after that), so a longer silence
/// means the reply is lost or late.
const READ_TIMEOUT: Duration = Duration::from_secs(120);

impl Remote {
    /// A client for the app at `target`; it connects on the first request.
    pub fn new(target: &ControlTarget) -> Self {
        Remote {
            addr: target.to_string(),
            conn: None,
            next_id: 1,
            read_timeout: READ_TIMEOUT,
            token: None,
            max_request: None,
            #[cfg(not(target_arch = "wasm32"))]
            control_port: None,
            #[cfg(not(target_arch = "wasm32"))]
            control_token_file: None,
            #[cfg(not(target_arch = "wasm32"))]
            last_reply: None,
        }
    }

    /// A running app's `--control` channel at `target`. Each connection signs in through the
    /// challenge handshake with the token the app's current run keeps, from `token_file` when
    /// given ([`control_token::candidates`], read when connecting, so a restarted app's new token is
    /// picked up).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn control(target: &ControlTarget, token_file: Option<std::path::PathBuf>) -> Self {
        Remote { control_port: Some(target.port), control_token_file: token_file, ..Remote::new(target) }
    }

    /// The open window's agents channel on `127.0.0.1:port`, signed in with `token` (from the
    /// connection file's token file) through the challenge handshake, now and on every reconnect.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn agents(port: u16, token: String) -> Result<Self, RemoteError> {
        let mut r = Remote {
            addr: format!("127.0.0.1:{port}"),
            conn: None,
            next_id: 1,
            read_timeout: READ_TIMEOUT,
            token: Some(token),
            max_request: Some(craft_automation::security::MAX_REQUEST_BYTES),
            control_port: None,
            control_token_file: None,
            last_reply: None,
        };
        r.connection()?;
        Ok(r)
    }

    /// The open connection, connecting (and signing in, on a channel with a token) first when
    /// there is none.
    fn connection(&mut self) -> Result<&mut Connection, RemoteError> {
        // The app closes a `--control` connection that has been idle for `IDLE_CLOSE`, without a
        // reply, and a write to it still succeeds: so it is not used after half that, and the
        // call goes out on a new connection, never lost with the old one.
        #[cfg(not(target_arch = "wasm32"))]
        if self.control_port.is_some() && self.last_reply.is_some_and(|at| at.elapsed() >= control_token::IDLE_CLOSE / 2) {
            self.conn = None;
        }
        if self.conn.is_none() {
            // The token files are read before connecting, so reading them doesn't use up the
            // app's sign-in deadline; a missing one is reported after the connection, so an app
            // that isn't running still says so first.
            #[cfg(not(target_arch = "wasm32"))]
            let tokens = match (&self.token, self.control_port) {
                (Some(token), _) => Ok(control_token::Candidates { tokens: vec![token.clone()], unread: vec![] }),
                (None, Some(port)) => control_token::candidates(self.control_token_file.as_deref(), profile::config_dir().as_deref(), port),
                (None, None) => Ok(control_token::Candidates { tokens: vec![], unread: vec![] }),
            };
            #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
            let mut conn = connect(&self.addr, self.read_timeout)?;
            #[cfg(not(target_arch = "wasm32"))]
            {
                let found = tokens.map_err(RemoteError::SignIn)?;
                if !found.tokens.is_empty() {
                    let mut hint = if self.control_port.is_some() { control_token::WHERE_THE_TOKEN_IS.to_owned() } else { String::new() };
                    if !found.unread.is_empty() {
                        // A token file that couldn't be read may have been the current one.
                        hint = format!("{hint}. Token files that could not be read: {}", found.unread.join("; "));
                    }
                    conn = sign_in_with_any(conn, &self.addr, self.read_timeout, &found.tokens, &hint)?;
                }
            }
            self.conn = Some(conn);
        }
        self.conn.as_mut().ok_or(RemoteError::Closed)
    }

    /// One request/reply exchange. On failure the flag says whether the request line was already
    /// written to the socket (so the app may have executed it).
    fn roundtrip(&mut self, method: &str, params: &Value) -> Result<Value, (RemoteError, bool)> {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({"id": id, "method": method, "params": params}).to_string();
        if let Some(max) = self.max_request.filter(|max| line.len() > *max) {
            return Err((RemoteError::TooLarge { max }, false));
        }
        let (w, r) = self.connection().map_err(|e| (e, false))?;
        writeln!(w, "{line}").map_err(|e| (e.into(), false))?;
        let mut buf = String::new();
        r.read_line(&mut buf).map_err(|e| (e.into(), true))?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.last_reply = Some(std::time::Instant::now());
        }
        if buf.is_empty() {
            return Err((RemoteError::Closed, true));
        }
        let v: Value = serde_json::from_str(&buf).map_err(|e| (e.into(), true))?;
        let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let reply_id = v.get("id").filter(|id| !id.is_null());
        // The app answers a request with its id. A reply with another id answers another request (a
        // late reply to one that timed out), and so does a success with none.
        if reply_id.is_some_and(|got| got.as_u64() != Some(id)) || (ok && reply_id.is_none()) {
            let got = reply_id.map_or_else(|| "none".to_owned(), Value::to_string);
            return Err((RemoteError::OutOfStep { expected: id, got }, true));
        }
        if ok {
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
        if reply_id.is_none() {
            // A refusal with no id (too many connections, a line the app can't read) is the app's
            // last word on this connection: it closes it.
            self.conn = None;
        }
        Err((RemoteError::App(v.get("error").and_then(Value::as_str).unwrap_or("error").to_string()), true))
    }

    /// Calls `method`. A request lost with its connection is sent once more on a fresh one when
    /// it only reads state, or when it never went out. A connection that is lost or out of step
    /// is never used again, so a reply that arrives late on it is not read as the answer to a
    /// later call.
    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, RemoteError> {
        // A call that changes state and went out before its connection was lost may have run.
        let may_have_run = |e: &RemoteError, sent: bool| sent && e.is_lost_connection() && !is_read_only(method);
        let report = |(e, sent): (RemoteError, bool)| {
            if may_have_run(&e, sent) { RemoteError::Unconfirmed { method: method.to_owned(), source: Box::new(e) } } else { e }
        };
        match self.attempt(method, &params) {
            Err((e, sent)) if e.is_lost_connection() && !may_have_run(&e, sent) => self.attempt(method, &params).map_err(report),
            first => first.map_err(report),
        }
    }

    /// One [`Self::roundtrip`]; a failure that loses the connection drops it.
    fn attempt(&mut self, method: &str, params: &Value) -> Result<Value, (RemoteError, bool)> {
        let result = self.roundtrip(method, params);
        if result.as_ref().is_err_and(|(e, _)| e.is_lost_connection()) {
            self.conn = None;
        }
        result
    }
}

/// Connects to `addr` (`host:port`), trying each address it resolves to. A read on the connection
/// gives up after `read_timeout`.
fn connect(addr: &str, read_timeout: Duration) -> Result<Connection, RemoteError> {
    let socks = addr.to_socket_addrs().map_err(|source| RemoteError::Resolve { addr: addr.to_owned(), source })?;
    let mut last = None;
    for sock in socks {
        match TcpStream::connect_timeout(&sock, Duration::from_millis(800)) {
            Ok(s) => {
                s.set_read_timeout(Some(read_timeout))?;
                let r = s.try_clone()?;
                return Ok((s, BufReader::new(r)));
            }
            Err(e) => last = Some(e),
        }
    }
    Err(match last {
        Some(source) => RemoteError::Unreachable { addr: addr.to_owned(), source },
        None => RemoteError::NoAddress { addr: addr.to_owned() },
    })
}

/// Signs `conn` in with the first of `tokens` the app proves it holds. A token it can't prove is
/// another run's: nothing was sent with it, so the next one is tried on a new connection (the app
/// still waits on the old one). `hint` ends the message when none fits.
#[cfg(not(target_arch = "wasm32"))]
fn sign_in_with_any(mut conn: Connection, addr: &str, read_timeout: Duration, tokens: &[String], hint: &str) -> Result<Connection, RemoteError> {
    for (i, token) in tokens.iter().enumerate() {
        if i > 0 {
            conn = connect(addr, read_timeout)?;
        }
        if sign_in(&mut conn, addr, token)? {
            return Ok(conn);
        }
    }
    let hint = if hint.is_empty() { String::new() } else { format!(". {hint}") };
    Err(RemoteError::SignIn(format!("{addr} could not prove it holds SoundCraft's token; nothing was sent to it{hint}")))
}

/// The challenge handshake on a fresh agents-channel connection: `auth.challenge` with our nonce,
/// check the app's proof, then send ours. Nothing derived from the token goes to a listener that
/// can't prove it holds it. `Ok(false)`: the app couldn't prove it holds `token` (it holds
/// another), and nothing was sent.
#[cfg(not(target_arch = "wasm32"))]
fn sign_in(conn: &mut Connection, addr: &str, token: &str) -> Result<bool, RemoteError> {
    use craft_automation::security::{self, ProofRole};
    let failed = |e: security::AutomationError| RemoteError::SignIn(e.to_string());
    let client_nonce = security::generate_nonce().map_err(failed)?;
    let challenge = handshake_step(conn, security::CHALLENGE_METHOD, json!({"clientNonce": client_nonce}))?
        .map_err(|e| RemoteError::SignIn(format!("{addr} refused challenge authentication ({e}); the token was not used")))?;
    let field = |key: &str| challenge.get(key).and_then(Value::as_str).filter(|v| security::is_hex256(v)).map(str::to_owned);
    let (Some(server_nonce), Some(server_proof)) = (field("serverNonce"), field("serverProof")) else {
        return Err(RemoteError::SignIn(format!("{addr} answered the challenge without a proof; the token was not used")));
    };
    if !security::proof_matches(token, ProofRole::Server, &client_nonce, &server_nonce, &server_proof) {
        return Ok(false);
    }
    let proof = security::handshake_proof(token, ProofRole::Client, &client_nonce, &server_nonce).map_err(failed)?;
    handshake_step(conn, security::AUTH_METHOD, json!({"proof": proof}))?
        .map_err(|e| RemoteError::SignIn(format!("SoundCraft refused the token: {e}")))?;
    Ok(true)
}

/// One handshake request (id 0) and its reply: `Err` when the connection failed, `Ok(Err)` when
/// the app answered with an error.
#[cfg(not(target_arch = "wasm32"))]
fn handshake_step(conn: &mut Connection, method: &str, params: Value) -> Result<Result<Value, String>, RemoteError> {
    let (w, r) = conn;
    writeln!(w, "{}", json!({"id": 0, "method": method, "params": params}))?;
    let mut buf = String::new();
    r.read_line(&mut buf)?;
    if buf.is_empty() {
        return Err(RemoteError::Closed);
    }
    let v: Value = serde_json::from_str(&buf)?;
    Ok(if v.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    } else {
        Err(v.get("error").and_then(Value::as_str).unwrap_or("error").to_string())
    })
}

/// Methods that only read state, so repeating them after a lost reply is harmless.
fn is_read_only(method: &str) -> bool {
    matches!(
        method,
        "session.inspect"
            | "document.inspect"
            | "engine.commands"
            | "engine.parity"
            | "ui.inspect"
            | "ui.menu.list"
            | "ui.system_usage"
            | "agent.folders"
    )
}

impl Backend for Remote {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.request(method, params).map_err(|e| e.to_string())
    }
    fn has_ui(&self) -> bool {
        true
    }
    fn describe(&self) -> String {
        if self.token.is_some() {
            format!("the open SoundCraft window (agents channel at {})", self.addr)
        } else {
            format!("SoundCraft app at {}", self.addr)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A listener that signs connections in with `token`, as the app does, and answers each
    /// signed-in request with `null`; one thread per connection, since a client that can't use a
    /// token leaves its connection waiting.
    #[cfg(not(target_arch = "wasm32"))]
    fn signing_in_app(token: String) -> String {
        use craft_automation::security::{AuthStep, ServerHandshake};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for sock in listener.incoming().flatten() {
                let token = token.clone();
                std::thread::spawn(move || {
                    let mut out = sock.try_clone().unwrap();
                    let mut handshake = ServerHandshake::new();
                    let mut signed_in = false;
                    for line in BufReader::new(sock).lines().map_while(Result::ok) {
                        if signed_in {
                            let id = serde_json::from_str::<Value>(&line).ok().and_then(|v| v.get("id").cloned());
                            let _ = writeln!(out, "{}", json!({"id": id, "ok": true, "result": null}));
                            continue;
                        }
                        let (reply, step) = handshake.reply(&line, &token);
                        let _ = writeln!(out, "{reply}");
                        match step {
                            AuthStep::Challenged => {}
                            AuthStep::Rejected => return,
                            AuthStep::Authenticated => signed_in = true,
                        }
                    }
                });
            }
        });
        addr
    }

    /// When the newest token is another run's (a file whose time is off after a clock change), the
    /// next one is tried; when none fits, the message says where the app keeps its token.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_token_the_app_does_not_hold_is_passed_over_for_the_next() {
        let token = craft_automation::security::generate_token().unwrap();
        let stale = craft_automation::security::generate_token().unwrap();
        let addr = signing_in_app(token.clone());
        let timeout = Duration::from_secs(5);
        let conn = connect(&addr, timeout).unwrap();
        let (mut w, mut r) = sign_in_with_any(conn, &addr, timeout, &[stale.clone(), token], "where").unwrap();
        writeln!(w, "{}", json!({"id": 1, "method": "ping"})).unwrap();
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        assert!(line.contains("\"ok\":true"), "{line}");
        let conn = connect(&addr, timeout).unwrap();
        let e = sign_in_with_any(conn, &addr, timeout, &[stale], "where").map(|_| ()).unwrap_err().to_string();
        assert!(e.contains("where"), "{e}");
    }

    #[test]
    fn headless_executes_and_inspects() {
        let mut h = Headless::new(Engine::default());
        let r = h.call("engine.execute", json!({"command": "track.new", "params": {"count": 2, "format": "stereo"}}));
        assert!(r.is_ok(), "{r:?}");
        let s = h.call("session.inspect", json!({})).unwrap();
        assert_eq!(s["tracks"].as_array().map(Vec::len), Some(2));
        assert!(h.call("ui.click", json!({})).is_err());
        assert!(h.call("nope", json!({})).is_err());
    }

    /// A window command (#2242's `window.plugin`) says it needs the window, not that it is unknown; a
    /// mistyped `window.*` id is still unknown.
    #[test]
    fn headless_window_commands_say_they_need_the_window() {
        let mut h = Headless::new(Engine::default());
        let e = h.call("engine.execute", json!({"command": "window.plugin", "params": {"track": 1, "slot": 0}})).unwrap_err();
        assert!(e.contains("needs the open SoundCraft window"), "{e}");
        // Nothing plays or records here either, so Record doesn't answer as if it had.
        let e = h.call("engine.execute", json!({"command": "transport.record"})).unwrap_err();
        assert!(e.contains("needs the open SoundCraft window"), "{e}");
        // A typo is not a window command: it stays an unknown command.
        let e = h.call("engine.execute", json!({"command": "window.plguin"})).unwrap_err();
        assert!(e.contains("unknown command"), "{e}");
    }

    /// The devices answer before a command is said to need the window; what they leave goes on as before.
    #[test]
    fn a_session_with_devices_runs_their_commands() {
        struct Recorder;
        impl DeviceCommands for Recorder {
            fn execute(&mut self, _: &mut Engine, id: &str, p: &Value) -> Option<Result<Value, String>> {
                (id == "transport.record").then(|| Ok(p.clone()))
            }
        }
        let mut h = Headless::new(Engine::default()).with_devices(Box::new(Recorder));
        let mut run = |id: &str| h.call("engine.execute", json!({"command": id, "params": {"seconds": 2}}));
        assert_eq!(run("transport.record"), Ok(json!({"seconds": 2})));
        assert!(run("transport.toggle").unwrap_err().contains("needs the open SoundCraft window"));
        assert!(run("engine.commands").is_ok());
    }

    /// Headless (plain `mcp` with no window), the conversion quality is the engine's own
    /// `setup.src_quality`, and an import after it converts at that quality.
    #[test]
    fn headless_sets_the_conversion_quality_an_import_uses() {
        use soundcraft_engine::SrcQuality;
        let dir = std::env::temp_dir().join(format!("sc-headless-src-quality-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tone: Vec<f32> = (0..8_820).map(|i| ((i as f32 * 2.9).sin() + (i as f32 * 0.37).sin()) * 0.2).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 44_100, channels: vec![tone] };
        let opts = craft_audio::EncodeOptions::default().with_bit_depth(craft_audio::BitDepth::Float32).with_dither(false);
        let wav = dir.join("bright.wav");
        std::fs::write(&wav, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
        let wav = wav.to_string_lossy().into_owned();

        let mut h = Headless::new(Engine::default()).without_window();
        assert!(h.call("ui.src_quality", json!({"quality": "best"})).unwrap_err().contains("needs the open SoundCraft window"));
        let r = h.call("engine.execute", json!({"command": "setup.src_quality", "params": {"quality": "best"}})).unwrap();
        assert_eq!(r["quality"], "best");
        h.call("engine.execute", json!({"command": "file.import_audio", "params": {"path": wav}})).unwrap();
        let imported = |e: &Engine| {
            let src = e.session().sources[0].id;
            e.session().pool.get(src).unwrap().buffer.channels.clone()
        };
        // What an engine set to each quality directly imports (checked against the converter in
        // the engine's own tests).
        let at = |q| {
            let mut e = Engine::default();
            e.set_src_quality(q);
            e.execute("file.import_audio", &json!({"path": wav})).unwrap();
            imported(&e)
        };
        let got = imported(&h.engine);
        assert!(got == at(SrcQuality::Best), "converted at Best");
        assert!(got != at(SrcQuality::Better), "not at the default");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_reports_unreachable() {
        let mut r = Remote::new(&ControlTarget { host: Some("127.0.0.1".into()), port: 1 });
        let e = r.request("session.inspect", json!({})).unwrap_err();
        assert!(matches!(e, RemoteError::Unreachable { .. }), "{e:?}");
        assert!(e.to_string().starts_with("cannot reach SoundCraft at 127.0.0.1:1: "), "{e}");
    }

    #[test]
    fn remote_resolves_hostnames() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut r = Remote::new(&ControlTarget { host: Some("localhost".into()), port });
        assert!(r.connection().is_ok());
    }

    /// Fake app: accepts one connection per entry in `replies`, counts the request line it reads,
    /// then either drops the connection (`false`) or answers ok with the request's id (`true`).
    fn fake_app(replies: Vec<bool>) -> (ControlTarget, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ControlTarget { host: None, port: listener.local_addr().unwrap().port() };
        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = seen.clone();
        std::thread::spawn(move || {
            for answer in replies {
                let Ok((mut sock, _)) = listener.accept() else { return };
                let mut line = String::new();
                if BufReader::new(sock.try_clone().unwrap()).read_line(&mut line).unwrap_or(0) > 0 {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if answer {
                        let id = serde_json::from_str::<Value>(&line).map(|request| request["id"].clone()).unwrap_or(Value::Null);
                        let _ = writeln!(sock, "{}", json!({"id": id, "ok": true, "result": {"done": true}}));
                    }
                }
            }
        });
        (addr, seen)
    }

    #[test]
    fn remote_does_not_repeat_a_mutation_after_a_lost_reply() {
        let (addr, seen) = fake_app(vec![false, true]);
        let mut r = Remote::new(&addr);
        let err = r.call("engine.execute", json!({"command": "track.new"})).unwrap_err();
        assert!(err.contains("may or may not have been executed"), "{err}");
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn remote_retries_a_read_after_a_lost_reply() {
        let (addr, seen) = fake_app(vec![false, true]);
        let mut r = Remote::new(&addr);
        assert!(r.call("session.inspect", json!({})).is_ok());
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn remote_returns_an_app_error_unchanged() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ControlTarget { host: None, port: listener.local_addr().unwrap().port() };
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else { return };
            let mut line = String::new();
            let _ = BufReader::new(sock.try_clone().unwrap()).read_line(&mut line);
            let _ = writeln!(sock, "{}", json!({"id": 1, "ok": false, "error": "transport.locate: nothing to reset"}));
        });
        let mut r = Remote::new(&addr);
        let err = r.call("engine.execute", json!({"command": "transport.locate"})).unwrap_err();
        assert_eq!(err, "transport.locate: nothing to reset");
    }

    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    /// A listener on a free loopback port, and a client for it that waits 200 ms for a reply.
    fn listener_and_client() -> (TcpListener, Remote) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut remote = Remote::new(&ControlTarget { host: None, port: listener.local_addr().unwrap().port() });
        remote.read_timeout = Duration::from_millis(200);
        (listener, remote)
    }

    /// The next connection, as a write half and a line reader.
    fn accept(listener: &TcpListener) -> Option<(TcpStream, BufReader<TcpStream>)> {
        let (sock, _) = listener.accept().ok()?;
        let reader = BufReader::new(sock.try_clone().ok()?);
        Some((sock, reader))
    }

    /// The next request on a connection; `None` when the client closed it.
    fn next_request(reader: &mut BufReader<TcpStream>) -> Option<Value> {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        serde_json::from_str(&line).ok()
    }

    /// Answers `request` ok, with its id and `result`.
    fn answer(sock: &mut TcpStream, request: &Value, result: Value) {
        let _ = writeln!(sock, "{}", json!({"id": request["id"], "ok": true, "result": result}));
    }

    /// Serves every later connection: each request is counted and answered `{"call": "own"}`.
    fn serve_own_answers(listener: &TcpListener, seen: &AtomicUsize) {
        while let Some((mut sock, mut reader)) = accept(listener) {
            while let Some(request) = next_request(&mut reader) {
                seen.fetch_add(1, Ordering::SeqCst);
                answer(&mut sock, &request, json!({"call": "own"}));
            }
        }
    }

    /// The case in #894: the reply to a call that timed out arrives late, on the connection the
    /// call used. The next call must get its own answer, not that one.
    #[test]
    fn a_late_reply_is_not_taken_for_the_next_calls_answer() {
        let (listener, mut remote) = listener_and_client();
        let (release, released) = mpsc::channel::<()>();
        let (written, late_reply_written) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let Some((mut sock, mut reader)) = accept(&listener) else { return };
            let Some(first) = next_request(&mut reader) else { return };
            // Hold the reply until the client has given up on it.
            let _ = released.recv();
            answer(&mut sock, &first, json!({"call": "first"}));
            let _ = written.send(());
            serve_own_answers(&listener, &AtomicUsize::new(0));
        });
        assert!(remote.call("engine.execute", json!({"command": "file.bounce_mix"})).is_err());
        release.send(()).unwrap();
        late_reply_written.recv().unwrap();
        assert_eq!(remote.call("session.inspect", json!({})), Ok(json!({"call": "own"})));
    }

    /// A reply is only an answer when it carries the request's id: another id, or a success with
    /// no id, is refused, the call is reported as unconfirmed, and the connection is not used again.
    #[test]
    fn a_reply_that_is_not_for_the_request_is_refused() {
        for reply in [
            json!({"id": 999, "ok": true, "result": {"call": "other"}}),
            json!({"id": "1", "ok": true, "result": {"call": "other"}}),
            json!({"ok": true, "result": {"call": "other"}}),
            json!({"id": 999, "ok": false, "error": "another call failed"}),
        ] {
            let (listener, mut remote) = listener_and_client();
            let other = reply.clone();
            std::thread::spawn(move || {
                let Some((mut sock, mut reader)) = accept(&listener) else { return };
                if next_request(&mut reader).is_some() {
                    let _ = writeln!(sock, "{other}");
                }
                serve_own_answers(&listener, &AtomicUsize::new(0));
            });
            let error = remote.call("engine.execute", json!({"command": "track.new"})).unwrap_err();
            assert!(error.contains("does not answer this request"), "{reply}: {error}");
            assert!(error.contains("may or may not have been executed"), "{reply}: {error}");
            assert_eq!(remote.call("engine.execute", json!({"command": "track.new"})), Ok(json!({"call": "own"})), "{reply}");
        }
    }

    /// The app refuses a connection or a bad line without an id, and closes. That is still the
    /// app's error, word for word, and the closed connection is not used for the next call.
    #[test]
    fn a_refusal_without_an_id_is_the_apps_error_and_ends_the_connection() {
        let (listener, mut remote) = listener_and_client();
        let seen = Arc::new(AtomicUsize::new(0));
        let counter = seen.clone();
        std::thread::spawn(move || {
            let Some((mut sock, mut reader)) = accept(&listener) else { return };
            if next_request(&mut reader).is_some() {
                let _ = writeln!(sock, "{}", json!({"ok": false, "error": "too many control connections"}));
            }
            drop((sock, reader));
            serve_own_answers(&listener, &counter);
        });
        assert_eq!(remote.call("engine.execute", json!({"command": "track.new"})), Err("too many control connections".to_string()));
        assert!(remote.conn.is_none(), "the app closed this connection");
        assert_eq!(remote.call("engine.execute", json!({"command": "track.new"})), Ok(json!({"call": "own"})));
        assert_eq!(seen.load(Ordering::SeqCst), 1, "the second call went out once, on a new connection");
    }

    /// A reply that is not JSON leaves the stream in an unknown state: the connection is dropped.
    #[test]
    fn an_unreadable_reply_ends_the_connection() {
        let (listener, mut remote) = listener_and_client();
        std::thread::spawn(move || {
            let Some((mut sock, mut reader)) = accept(&listener) else { return };
            if next_request(&mut reader).is_some() {
                let _ = writeln!(sock, "not json");
            }
            serve_own_answers(&listener, &AtomicUsize::new(0));
            drop((sock, reader));
        });
        let error = remote.call("engine.execute", json!({"command": "track.new"})).unwrap_err();
        assert!(error.contains("may or may not have been executed"), "{error}");
        assert!(remote.conn.is_none());
        assert_eq!(remote.call("session.inspect", json!({})), Ok(json!({"call": "own"})));
    }

    /// A reply that is not UTF-8 fails the read itself (`InvalidData`), before any JSON parsing. It
    /// is as unreadable as one that is not JSON: the connection is dropped, a call that changes
    /// state is unconfirmed, and a read is asked once more on a new connection.
    #[test]
    fn a_reply_that_is_not_text_ends_the_connection() {
        for (method, params) in [("engine.execute", json!({"command": "track.new"})), ("session.inspect", json!({}))] {
            let (listener, mut remote) = listener_and_client();
            let seen = Arc::new(AtomicUsize::new(0));
            let counter = seen.clone();
            std::thread::spawn(move || {
                let Some((mut sock, mut reader)) = accept(&listener) else { return };
                if next_request(&mut reader).is_some() {
                    counter.fetch_add(1, Ordering::SeqCst);
                    let _ = sock.write_all(b"\xff\n");
                }
                serve_own_answers(&listener, &counter);
                drop((sock, reader));
            });
            let result = remote.call(method, params);
            if is_read_only(method) {
                assert_eq!(result, Ok(json!({"call": "own"})), "{method}: asked once more on a new connection");
                assert_eq!(seen.load(Ordering::SeqCst), 2, "{method}");
            } else {
                let error = result.unwrap_err();
                assert!(error.contains("may or may not have been executed"), "{method}: {error}");
                assert_eq!(seen.load(Ordering::SeqCst), 1, "{method}: not sent again");
                assert!(remote.conn.is_none(), "{method}");
                assert_eq!(remote.call("session.inspect", json!({})), Ok(json!({"call": "own"})), "{method}: the next call uses a new connection");
            }
        }
    }

    /// Fake app that reads the request on each of its first `silent` connections and never
    /// answers it; later connections get their own answers. Counts every request it reads.
    fn app_silent_on(silent: usize) -> (Remote, Arc<AtomicUsize>) {
        let (listener, remote) = listener_and_client();
        let seen = Arc::new(AtomicUsize::new(0));
        let counter = seen.clone();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for _ in 0..silent {
                let Some((sock, mut reader)) = accept(&listener) else { return };
                if next_request(&mut reader).is_some() {
                    counter.fetch_add(1, Ordering::SeqCst);
                }
                // Keep the connection open and silent.
                held.push((sock, reader));
            }
            serve_own_answers(&listener, &counter);
        });
        (remote, seen)
    }

    /// A call that changes state and gets no reply in time may have run: it is not sent again, the
    /// error says so, and the connection is dropped so its late reply is never read.
    #[test]
    fn a_timed_out_mutation_is_unconfirmed_and_not_sent_again() {
        let (mut remote, seen) = app_silent_on(1);
        let error = remote.call("engine.execute", json!({"command": "track.new"})).unwrap_err();
        assert!(error.contains("may or may not have been executed"), "{error}");
        assert!(remote.conn.is_none());
        assert_eq!(seen.load(Ordering::SeqCst), 1);
    }

    /// A call that only reads state is asked once more on a new connection after a timeout.
    #[test]
    fn a_timed_out_read_is_asked_once_more_on_a_new_connection() {
        let (mut remote, seen) = app_silent_on(1);
        assert_eq!(remote.call("session.inspect", json!({})), Ok(json!({"call": "own"})));
        assert_eq!(seen.load(Ordering::SeqCst), 2);
    }

    /// When the second attempt times out too, the call fails after exactly two requests and no
    /// connection is kept.
    #[test]
    fn a_read_that_times_out_twice_fails_and_keeps_no_connection() {
        let (mut remote, seen) = app_silent_on(2);
        assert!(remote.call("session.inspect", json!({})).is_err());
        assert!(remote.conn.is_none());
        assert_eq!(seen.load(Ordering::SeqCst), 2);
        assert_eq!(remote.call("session.inspect", json!({})), Ok(json!({"call": "own"})), "the next call starts clean");
    }

    /// A call that changes state and could not be written to a dead connection is sent on a new
    /// one. When that attempt goes out and its reply is lost, the call may have run: the error
    /// says so, as it does when the first attempt is the one that went out.
    #[test]
    fn a_mutation_sent_on_the_second_attempt_and_not_answered_is_unconfirmed() {
        use std::io::Read;
        let (listener, mut remote) = listener_and_client();
        let seen = Arc::new(AtomicUsize::new(0));
        let counter = seen.clone();
        std::thread::spawn(move || {
            // Closing a connection with bytes still unread resets it, so the client's next write
            // on it fails.
            let Some((sock, reader)) = accept(&listener) else { return };
            std::thread::sleep(Duration::from_millis(50));
            drop((sock, reader));
            // The second attempt arrives on a new connection: read it and close without a reply.
            let Some((sock, mut reader)) = accept(&listener) else { return };
            if next_request(&mut reader).is_some() {
                counter.fetch_add(1, Ordering::SeqCst);
            }
            drop((sock, reader));
        });
        let (stream, _) = remote.connection().unwrap();
        writeln!(stream, "bytes the app never reads").unwrap();
        // Wait until the reset has arrived (the read stops timing out) and a write on
        // this socket fails, so the call below cannot be counted as already sent on it.
        // On some stacks (FreeBSD among them) a read can see the close while a later
        // write still succeeds, which made the client report the mutation unconfirmed
        // without opening the second connection the test is checking.
        let mut byte = [0u8; 1];
        for _ in 0..20 {
            match stream.read(&mut byte) {
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
                _ => break,
            }
        }
        for _ in 0..20 {
            if writeln!(stream, "probe").is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let error = remote.call("engine.execute", json!({"command": "track.new"})).unwrap_err();
        assert_eq!(seen.load(Ordering::SeqCst), 1, "the call went out once, on the second connection: {error}");
        assert!(error.contains("may or may not have been executed"), "{error}");
        assert!(remote.conn.is_none());
    }

    /// Calls that are answered in turn share one connection, and each gets its own answer.
    #[test]
    fn answered_calls_share_one_connection() {
        let (listener, mut remote) = listener_and_client();
        let connections = Arc::new(AtomicUsize::new(0));
        let counter = connections.clone();
        std::thread::spawn(move || {
            while let Some((mut sock, mut reader)) = accept(&listener) {
                counter.fetch_add(1, Ordering::SeqCst);
                while let Some(request) = next_request(&mut reader) {
                    let echo = json!({"method": request["method"], "id": request["id"]});
                    answer(&mut sock, &request, echo);
                }
            }
        });
        for (n, method) in ["session.inspect", "engine.execute", "ui.inspect"].into_iter().enumerate() {
            assert_eq!(remote.call(method, json!({})), Ok(json!({"method": method, "id": n + 1})));
        }
        assert_eq!(connections.load(Ordering::SeqCst), 1);
    }
}
