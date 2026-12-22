//! Loopback JSON-lines control server: one request per line, one reply per line.
//! This is the transport `soundcraft-cli app` and `soundcraft-cli mcp --connect PORT` use.
//! A line that is not a JSON object with a string `method` gets one error reply, and the
//! connection is closed.
//!
//! Each run makes a fresh token in a file only the user can read
//! (`soundcraft_automation::control_token`), and a connection must sign in with it before its
//! first request (`craft_automation::security::ServerHandshake`: the challenge handshake, or
//! `auth {token}`); anything else is refused and the connection closed. Sign-in must finish within
//! [`AUTH_DEADLINE`], with lines of at most [`MAX_AUTH_LINE`]; after it, a connection idle for
//! [`IDLE_TIMEOUT`] is closed.
//!
//! Lines are bounded ([`MAX_LINE`]): a longer one is refused and the connection closed, without
//! buffering the rest. So is the number of connections served at once ([`MAX_CONNECTIONS`]).

use craft_automation::security::{self, AuthStep, ServerHandshake};
use serde_json::{Value, json};
use soundcraft_ui_egui::ControlRequest;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Longest accepted request line (bytes, without the newline). The largest payload a request
/// carries is a plugin state for `mix.insert_state`: base64 of at most `b64::MAX_DECODED_BYTES`
/// (64 MiB, so about 85 MiB of text). Room for that and 1 MiB of JSON around it; replies
/// (screenshots) aren't bounded by this.
const MAX_LINE: usize = soundcraft_engine::model::b64::MAX_DECODED_BYTES.div_ceil(3) * 4 + (1 << 20);
// With MAX_CONNECTIONS, at most 1.5 GiB of request lines are buffered at once.
const _: () = assert!(MAX_LINE <= 96 << 20);
/// Connections served at once; further ones get an error line and are closed.
const MAX_CONNECTIONS: usize = 16;
/// Requests that may wait for the UI thread. Each connection handles one request at a time, so
/// this matches [`MAX_CONNECTIONS`] and makes the transport's bound explicit instead of relying
/// on an unbounded channel.
const MAX_QUEUED_REQUESTS: usize = MAX_CONNECTIONS;
/// How long a connection has to sign in, whatever it sends meanwhile.
const AUTH_DEADLINE: Duration = security::AUTH_DEADLINE;
/// Longest line read before sign-in: a sign-in frame is a few hundred bytes.
const MAX_AUTH_LINE: usize = security::MAX_REQUEST_BYTES;
/// A signed-in connection that sends nothing for this long is closed, giving back its slot. Long,
/// because `mcp --connect` keeps its connection between an agent's tool calls.
const IDLE_TIMEOUT: Duration = soundcraft_automation::control_token::IDLE_CLOSE;

/// How long a connection may take to sign in, and stay idle after.
#[derive(Clone, Copy)]
struct Limits {
    auth_deadline: Duration,
    idle: Duration,
}

const LIMITS: Limits = Limits { auth_deadline: AUTH_DEADLINE, idle: IDLE_TIMEOUT };

/// The token file this run made, removed when the app quits ([`remove_token`]).
static TOKEN_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Remove this run's token file, if it made one: a client started after the app quit finds no
/// token rather than one nothing accepts. Called on every controlled exit; a crash leaves the file,
/// which the next run on that port replaces and clients pass over for a newer one.
pub fn remove_token() {
    let taken = TOKEN_FILE.lock().map(|mut file| file.take()).unwrap_or_else(|poisoned| poisoned.into_inner().take());
    if let Some(path) = taken {
        soundcraft_automation::control_token::remove(&path);
    }
}

/// Bind the loopback control listener and return the request receiver. Port 0 picks a free one and the actual port is
/// printed, then the file holding this run's token (in the settings folder `settings`, or the temp folder without
/// one). Bind, token or spawn failures are logged instead of panicking; without a token nothing is served.
pub fn start(port: u16, ctx: egui::Context, settings: Option<&Path>) -> Receiver<ControlRequest> {
    let (tx, rx) = sync_channel::<ControlRequest>(MAX_QUEUED_REQUESTS);
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            log::error!("control server failed to bind 127.0.0.1:{port}: {e}");
            return rx;
        }
    };
    let actual = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    let (token_file, token) = match soundcraft_automation::control_token::issue(settings, actual) {
        Ok(issued) => issued,
        Err(e) => {
            log::error!("control server not started: cannot make its token: {e}");
            return rx;
        }
    };
    if let Ok(mut file) = TOKEN_FILE.lock() {
        *file = Some(token_file.clone());
    }
    log::info!("control server listening on 127.0.0.1:{actual}; token in {}", token_file.display());
    let token: Arc<str> = token.into();
    let spawned = std::thread::Builder::new().name("soundcraft-control".into()).spawn(move || accept_loop(listener, tx, ctx, token, LIMITS));
    // Only a server that is running is announced; the listener went with the thread that failed.
    match spawned {
        Ok(_) => {
            println!("SOUNDCRAFT_CONTROL_PORT={actual}");
            println!("SOUNDCRAFT_CONTROL_TOKEN_FILE={}", token_file.display());
        }
        Err(e) => {
            log::error!("control thread failed: {e}");
            remove_token();
        }
    }
    rx
}

/// A connection's place among [`MAX_CONNECTIONS`], given back when the connection ends (also when
/// its thread can't be started, or panics).
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Accept until the listener closes, admitting at most [`MAX_CONNECTIONS`] peers; excess peers get one error line.
/// Each admitted connection is served on its own thread, releasing its slot on exit.
fn accept_loop(listener: TcpListener, tx: SyncSender<ControlRequest>, ctx: egui::Context, token: Arc<str>, limits: Limits) {
    let open = Arc::new(AtomicUsize::new(0));
    for mut stream in listener.incoming().flatten() {
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            let _ = writeln!(stream, "{}", json!({"ok": false, "error": "too many control connections"}));
            continue;
        }
        let slot = Slot(Arc::clone(&open));
        let tx = tx.clone();
        let ctx = ctx.clone();
        let token = Arc::clone(&token);
        let _ = std::thread::Builder::new().name("soundcraft-control-conn".into()).spawn(move || {
            let _slot = slot;
            serve(stream, tx, ctx, &token, limits);
        });
    }
}

/// Why [`read_bounded_line`] read no line.
#[derive(Debug, PartialEq)]
enum LineError {
    /// The line is longer than allowed: answered with this message, then the connection closes.
    TooLong(String),
    /// The read failed or timed out: the connection closes without a reply, so a client that sent
    /// a request meanwhile sees it closed and may send it again on a new one.
    Read,
}

/// The read side of a connection: reads fail once the sign-in deadline has passed unauthenticated,
/// whatever the peer sends meanwhile, and after sign-in once it has been idle for its limit. The
/// stream's own timeout is set here, on the handle that reads: a clone's timeout isn't shared on
/// every platform.
struct Deadlines {
    stream: TcpStream,
    /// Until sign-in, the moment it must have finished by.
    sign_in_by: Option<Instant>,
    idle: Duration,
}

impl Deadlines {
    fn new(stream: TcpStream, limits: Limits) -> Self {
        let now = Instant::now();
        Self { stream, sign_in_by: Some(now.checked_add(limits.auth_deadline).unwrap_or(now)), idle: limits.idle }
    }

    /// Signed in: from now on only the idle limit applies.
    fn signed_in(&mut self) -> std::io::Result<()> {
        self.sign_in_by = None;
        self.stream.set_read_timeout(Some(self.idle))
    }
}

impl Read for Deadlines {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(by) = self.sign_in_by {
            let left = by.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "not signed in in time"));
            }
            self.stream.set_read_timeout(Some(left))?;
        }
        self.stream.read(buf)
    }
}

/// Read one `\n`-terminated line of at most `max` bytes into `buf` (newline stripped).
/// `Ok(false)` at end of stream; `Err` when the line is too long or the read fails.
fn read_bounded_line(reader: &mut impl BufRead, buf: &mut Vec<u8>, max: usize) -> Result<bool, LineError> {
    buf.clear();
    // `take` bounds the bytes buffered for one line: a peer can't make us allocate more than `max`.
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    let n = reader.take(limit).read_until(b'\n', buf).map_err(|_| LineError::Read)?;
    if n == 0 {
        return Ok(false);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        return Ok(true);
    }
    if buf.len() > max {
        return Err(LineError::TooLong(format!("request line longer than {max} bytes; closing the connection")));
    }
    // Last line without a newline, then end of stream.
    Ok(true)
}

/// The UI and the queue deadline race to clear the same pending flag. Once
/// admitted, an offline command keeps its reply slot until the result arrives
/// or the channel closes. Other waveform commands get one extra interval.
fn wait_for_reply(
    rx: Receiver<Value>,
    pending: Option<Arc<AtomicBool>>,
    offline: bool,
    interval: Duration,
    mut keep_alive: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<Value> {
    let mut admitted = false;
    loop {
        match rx.recv_timeout(interval) {
            Ok(reply) => return Ok(reply),
            Err(error) => {
                if !admitted && pending.as_ref().is_none_or(|flag| flag.swap(false, Ordering::AcqRel)) {
                    return Ok(json!({"ok":false,"error":"timeout"}));
                }
                if error == RecvTimeoutError::Disconnected || (admitted && !offline) {
                    return Ok(json!({"ok":false,"error":"Operation admitted but result unknown. Inspect before retrying."}));
                }
                admitted = true;
                if offline {
                    keep_alive()?;
                }
            }
        }
    }
}

/// Sign the connection in with `token` ([`sign_in`]), then answer newline-delimited JSON requests: bound each line,
/// forward it to the UI thread with a 90 s admission deadline, and stop at EOF, invalid UTF-8, a closed request queue, a
/// connection idle for [`IDLE_TIMEOUT`] (closed without a reply) or a line that isn't a request (see [`parse_request`]). That line gets one
/// error reply first.
fn serve(stream: TcpStream, tx: SyncSender<ControlRequest>, ctx: egui::Context, token: &str, limits: Limits) {
    // A peer that stops reading (a large screenshot reply) can't hold the thread.
    let _ = stream.set_write_timeout(Some(security::IO_TIMEOUT));
    let Ok(read) = stream.try_clone() else { return };
    let mut out = stream;
    let mut reader = BufReader::new(Deadlines::new(read, limits));
    let mut buf = Vec::new();
    if !sign_in(&mut reader, &mut out, &mut buf, token) {
        return;
    }
    loop {
        match read_bounded_line(&mut reader, &mut buf, MAX_LINE) {
            Ok(true) => {}
            Ok(false) | Err(LineError::Read) => break,
            Err(LineError::TooLong(e)) => {
                let _ = writeln!(out, "{}", json!({"ok": false, "error": e}));
                break;
            }
        }
        // Bytes that aren't UTF-8 end the connection, as `BufRead::lines` did.
        let Ok(line) = std::str::from_utf8(&buf) else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = security::repeat_auth_reply(line) {
            if writeln!(out, "{reply}").is_err() {
                break;
            }
            continue;
        }
        let reply = match parse_request(line) {
            Ok((id, method, params)) => {
                let offline = soundcraft_automation::offline_request(&method, &params);
                let (mut req, rrx) = ControlRequest::new(method, params);
                let pending = req.bind_waveform(&ctx);
                match tx.try_send(req) {
                    Ok(()) => {
                        ctx.request_repaint();
                        // Leading JSON whitespace keeps a bounded socket read alive
                        // while preserving one complete reply line per request.
                        let Ok(mut r) = wait_for_reply(rrx, pending, offline, Duration::from_secs(90), || out.write_all(b" ")) else {
                            break;
                        };
                        if let Some(o) = r.as_object_mut() {
                            o.insert("id".into(), id);
                        }
                        r
                    }
                    // Refuse rather than grow or block: the UI drains a bounded batch each tick.
                    Err(TrySendError::Full(_)) => json!({"ok": false, "id": id, "error": "control queue full"}),
                    Err(TrySendError::Disconnected(_)) => break,
                }
            }
            // Control clients send one request object per line. A peer that sends anything else isn't
            // one: answer once and close, so nothing it sends after that line runs.
            Err(e) => {
                let _ = writeln!(out, "{}", json!({"ok": false, "error": format!("{e}; closing the connection")}));
                break;
            }
        };
        if writeln!(out, "{reply}").is_err() {
            break;
        }
    }
}

/// Read sign-in frames until the connection is signed in with `token` (`true`) or refused, gone or out of time
/// (`false`; a refusal is answered first). No request is answered before.
fn sign_in(reader: &mut BufReader<Deadlines>, out: &mut TcpStream, buf: &mut Vec<u8>, token: &str) -> bool {
    let mut handshake = ServerHandshake::new();
    loop {
        match read_bounded_line(reader, buf, MAX_AUTH_LINE) {
            Ok(true) => {}
            Ok(false) | Err(LineError::Read) => return false,
            Err(LineError::TooLong(e)) => {
                let _ = writeln!(out, "{}", json!({"ok": false, "error": e}));
                return false;
            }
        }
        let line = String::from_utf8_lossy(buf);
        if line.trim().is_empty() {
            continue;
        }
        let (reply, step) = handshake.reply(&line, token);
        if writeln!(out, "{reply}").is_err() {
            return false;
        }
        match step {
            AuthStep::Challenged => {}
            AuthStep::Rejected => return false,
            AuthStep::Authenticated => return reader.get_mut().signed_in().is_ok(),
        }
    }
}

/// A request line's `(id, method, params)`. The line must be a JSON object with a string `method`;
/// otherwise the error says what it is instead.
fn parse_request(line: &str) -> Result<(Value, String, Value), String> {
    let msg = serde_json::from_str::<Value>(line).map_err(|e| format!("bad JSON: {e}"))?;
    let Some(msg) = msg.as_object() else { return Err("not a request: expected a JSON object".into()) };
    let Some(method) = msg.get("method").and_then(Value::as_str) else { return Err("not a request: no string `method`".into()) };
    Ok((msg.get("id").cloned().unwrap_or(Value::Null), method.to_string(), msg.get("params").cloned().unwrap_or(json!({}))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offline_request_that_loses_admission_cannot_start_late() {
        let (mut req, rx) = ControlRequest::new("engine.execute", json!({"command":"clip.wave_stems"}));
        let pending = req.bind_waveform(&egui::Context::default()).unwrap();
        let reply = wait_for_reply(rx, Some(pending.clone()), true, Duration::ZERO, || Err(std::io::ErrorKind::BrokenPipe.into())).unwrap();
        assert_eq!(reply["error"], "timeout");
        assert!(!pending.swap(false, Ordering::AcqRel), "the queue timeout withdrew the request");
    }

    #[test]
    fn admitted_offline_work_delivers_the_real_outcome_across_multiple_intervals() {
        for outcome in [json!({"ok":true,"result":{"tracks":[4,5]}}), json!({"ok":false,"error":"processor failed"})] {
            let (mut req, rx) = ControlRequest::new("command", json!({"id":"clip.wave_stems"}));
            let pending = req.bind_waveform(&egui::Context::default()).unwrap();
            assert!(pending.swap(false, Ordering::AcqRel));
            let mut intervals = 0;
            let reply = wait_for_reply(rx, Some(pending), true, Duration::ZERO, || {
                intervals += 1;
                if intervals == 3 {
                    req.reply.send(outcome.clone()).unwrap();
                }
                assert!(intervals <= 3);
                Ok(())
            })
            .unwrap();
            assert_eq!(reply, outcome);
        }
    }

    #[test]
    fn loss_of_the_admitted_reply_is_unconfirmed_and_a_closed_socket_releases_the_slot() {
        let (tx, rx) = std::sync::mpsc::channel();
        drop(tx);
        let admitted = || Some(Arc::new(AtomicBool::new(false)));
        let reply = wait_for_reply(rx, admitted(), true, Duration::ZERO, || Ok(())).unwrap();
        assert!(reply["error"].as_str().unwrap().contains("Inspect before retrying"));
        let (tx, rx) = std::sync::mpsc::channel();
        let lost = wait_for_reply(rx, admitted(), true, Duration::ZERO, || Err(std::io::ErrorKind::BrokenPipe.into()));
        assert!(lost.is_err());
        assert!(tx.send(Value::Null).is_err());
        let (_tx, rx) = std::sync::mpsc::channel();
        let ordinary = wait_for_reply(rx, admitted(), false, Duration::ZERO, || Err(std::io::ErrorKind::BrokenPipe.into())).unwrap();
        assert_eq!(ordinary, reply, "other waveform commands retain a bounded wait");
    }

    #[test]
    fn lines_are_read_up_to_the_limit() {
        let mut buf = Vec::new();
        let mut input: &[u8] = b"aaaaaaaaaa\nbb\r\ncc";
        assert_eq!(read_bounded_line(&mut input, &mut buf, 10), Ok(true));
        assert_eq!(buf, b"aaaaaaaaaa", "a line exactly at the limit is accepted");
        assert_eq!(read_bounded_line(&mut input, &mut buf, 10), Ok(true));
        assert_eq!(buf, b"bb", "CRLF is stripped");
        assert_eq!(read_bounded_line(&mut input, &mut buf, 10), Ok(true));
        assert_eq!(buf, b"cc", "a last line without a newline is still read");
        assert_eq!(read_bounded_line(&mut input, &mut buf, 10), Ok(false), "then end of stream");
    }

    #[test]
    fn an_overlong_line_is_refused_without_reading_the_rest() {
        let mut buf = Vec::new();
        let long = [b'x'; 100];
        let mut input: &[u8] = &long;
        assert!(read_bounded_line(&mut input, &mut buf, 10).is_err());
        assert!(buf.len() <= 11, "at most limit + 1 bytes are buffered, got {}", buf.len());
        assert_eq!(input.len(), 100 - 11, "the rest of the line is left unread");
    }

    #[test]
    fn the_largest_plugin_state_fits_in_a_line() {
        let state = soundcraft_engine::model::b64::MAX_DECODED_BYTES.div_ceil(3) * 4;
        let request = json!({"id": 1, "method": "engine.execute", "params": {"command": "mix.insert_state", "params": {"track": "Audio 1", "slot": 0, "state": ""}}});
        assert!(state + request.to_string().len() <= MAX_LINE);
    }

    /// The token the test servers sign connections in with.
    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// The control server on a loopback port, with a stand-in UI that echoes each method;
    /// connections sign in with [`TOKEN`] within `limits`.
    fn serve_echo_with(limits: Limits) -> std::net::SocketAddr {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = sync_channel::<ControlRequest>(MAX_QUEUED_REQUESTS);
        std::thread::spawn(move || accept_loop(listener, tx, egui::Context::default(), TOKEN.into(), limits));
        std::thread::spawn(move || {
            for req in rx {
                let _ = req.reply.send(json!({"ok": true, "method": req.method}));
            }
        });
        addr
    }

    fn serve_echo() -> std::net::SocketAddr {
        serve_echo_with(LIMITS)
    }

    /// A connection to `addr`, signed in with the one-frame `auth {token}`.
    fn signed_in(addr: std::net::SocketAddr) -> TcpStream {
        let mut c = TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        writeln!(c, "{}", json!({"id": 0, "method": "auth", "params": {"token": TOKEN}})).unwrap();
        let mut line = String::new();
        BufReader::new(&mut c).read_line(&mut line).unwrap();
        assert!(line.contains("\"authenticated\":true"), "{line}");
        c
    }

    /// Is the connection closed (end of stream or reset) after what was read?
    fn closed(r: &mut impl BufRead) -> bool {
        let mut line = String::new();
        match r.read_line(&mut line) {
            Ok(n) => n == 0,
            Err(e) => e.kind() == std::io::ErrorKind::ConnectionReset,
        }
    }

    /// Nothing is answered before sign-in: a request, a wrong token or junk gets one refusal and
    /// the connection is closed, so the request after it never runs.
    #[test]
    fn requests_before_signing_in_are_refused() {
        let addr = serve_echo();
        let wrong = json!({"id": 0, "method": "auth", "params": {"token": TOKEN.replace('0', "1")}}).to_string();
        for first in [r#"{"id":1,"method":"session.inspect"}"#, wrong.as_str(), "GET / HTTP/1.1", r#"{"id":1,"method":"auth"}"#] {
            let mut c = TcpStream::connect(addr).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            c.write_all(format!("{first}\n{{\"id\":6,\"method\":\"ping\"}}\n").as_bytes()).unwrap();
            let mut r = BufReader::new(c);
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            assert!(line.contains("authentication required"), "{first}: {line}");
            assert!(closed(&mut r), "{first}: a request was answered without signing in");
        }
    }

    /// `Remote`'s challenge handshake, the one `soundcraft-cli app` signs in with, is accepted, and
    /// a client holding another token is refused.
    #[test]
    fn the_cli_signs_in_with_the_challenge_handshake() {
        let addr = serve_echo();
        let mut remote = soundcraft_automation::Remote::agents(addr.port(), TOKEN.into()).unwrap();
        assert_eq!(remote.request("ping", json!({})).unwrap(), Value::Null);
        let other = security::generate_token().unwrap();
        assert!(soundcraft_automation::Remote::agents(addr.port(), other).is_err());
    }

    /// A connection that doesn't sign in in time is closed, giving back its slot.
    #[test]
    fn a_silent_connection_is_closed_at_the_sign_in_deadline() {
        let addr = serve_echo_with(Limits { auth_deadline: Duration::from_millis(200), ..LIMITS });
        let c = TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert!(closed(&mut BufReader::new(c)), "the unauthenticated connection stays open");
    }

    /// An idle connection is closed without a reply line: a reply with no id would be taken for
    /// the answer to a request the client sends just then, which it would not send again.
    #[test]
    fn an_idle_connection_is_closed_without_a_reply() {
        let addr = serve_echo_with(Limits { idle: Duration::from_millis(200), ..LIMITS });
        let c = signed_in(addr);
        std::thread::sleep(Duration::from_millis(500));
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert!(closed(&mut BufReader::new(c)), "the idle connection stays open, or was answered");
    }

    #[test]
    fn requests_are_answered_with_their_ids() {
        let addr = serve_echo();
        let mut c = signed_in(addr);
        c.write_all(b"{\"id\":3,\"method\":\"ping\"}\r\n\n{\"id\":4,\"method\":\"pong\"}\n").unwrap();
        let mut r = BufReader::new(c);
        for (id, method) in [(3, "ping"), (4, "pong")] {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!((v["id"].as_i64(), v["method"].as_str()), (Some(id), Some(method)), "{line}");
        }
    }

    #[test]
    fn extra_connections_are_refused() {
        let addr = serve_echo();
        // Idle connections are accepted in order and held open.
        let held: Vec<TcpStream> = (0..MAX_CONNECTIONS).map(|_| TcpStream::connect(addr).unwrap()).collect();
        let mut extra = TcpStream::connect(addr).unwrap();
        extra.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut line = String::new();
        BufReader::new(&mut extra).read_line(&mut line).unwrap();
        assert!(line.contains("too many control connections"), "{line}");
        drop(held);
    }

    #[test]
    fn a_line_that_is_not_a_request_ends_the_connection() {
        let addr = serve_echo();
        for junk in ["not json", "[1, 2]", "\"ping\"", r#"{"id": 5}"#, r#"{"id": 5, "method": 7}"#] {
            let mut c = signed_in(addr);
            // One write, so both lines arrive together and the request after the junk is waiting.
            c.write_all(format!("{junk}\n{{\"id\":6,\"method\":\"ping\"}}\n").as_bytes()).unwrap();
            let mut r = BufReader::new(c);
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["ok"].as_bool(), Some(false), "{junk}: {line}");
            line.clear();
            let closed = match r.read_line(&mut line) {
                Ok(n) => n == 0,
                Err(e) => e.kind() == std::io::ErrorKind::ConnectionReset,
            };
            assert!(closed, "{junk}: the connection stays open and the next request is answered: {line}");
        }
    }
}
