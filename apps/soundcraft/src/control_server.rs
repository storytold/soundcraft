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

use craft_automation::protocol::REPLY_DEADLINE;
use craft_automation::security::{self, AuthStep, ServerHandshake};
use serde_json::{Value, json};
use soundcraft_automation::control_token::IssueError;
use soundcraft_ui_egui::ControlRequest;
use soundcraft_ui_egui::control::{Dispatch, expired_error};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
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

/// How long a request waits for its reply before its client is told it timed out.
const REPLY_TIMEOUT: Duration = Duration::from_secs(90);

/// How long a connection may take to sign in, wait for a reply, and stay idle after.
#[derive(Clone, Copy)]
struct Limits {
    auth_deadline: Duration,
    idle: Duration,
    reply: Duration,
}

const LIMITS: Limits = Limits { auth_deadline: AUTH_DEADLINE, idle: IDLE_TIMEOUT, reply: REPLY_TIMEOUT };

/// The token file this run makes or made, kept from the start: [`remove_token`] removes it even
/// when the app quits before the control thread has made it.
static TOKEN_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Set by [`remove_token`] as the app quits: the control thread stops making its token, and a
/// server it hasn't announced yet is never served.
static QUITTING: AtomicBool = AtomicBool::new(false);

/// Whether the control thread's token step is over (the token made and announced, or given up), and
/// the signal [`remove_token`] waits on so the file is removed only once the step that writes it
/// has ended and the announcement of its path is out.
static TOKEN_STEP_DONE: (Mutex<bool>, Condvar) = (Mutex::new(true), Condvar::new());

/// How long [`remove_token`] waits for a token step still running: one helper run (10 s) and its
/// checks.
const TOKEN_SETTLE_LIMIT: Duration = Duration::from_secs(15);

/// Marks the token step settled when the control thread drops it, also when the thread panics.
struct Settle;

impl Settle {
    /// Start waiting: no cleanup may run until the returned value is dropped.
    fn start() -> Self {
        if let Ok(mut done) = TOKEN_STEP_DONE.0.lock() {
            *done = false;
        }
        Settle
    }
}

impl Drop for Settle {
    fn drop(&mut self) {
        if let Ok(mut done) = TOKEN_STEP_DONE.0.lock() {
            *done = true;
            TOKEN_STEP_DONE.1.notify_all();
        }
    }
}

/// Remove this run's token file, if it made one: a client started after the app quit finds no
/// token rather than one nothing accepts. Called on every controlled exit; a crash leaves the file,
/// which the next run on that port replaces and clients pass over for a newer one. A token step
/// still running is waited for, so the file it writes is removed too; if it outlasts
/// [`TOKEN_SETTLE_LIMIT`], the file as far as written is removed and the control thread removes it
/// again should it finish before the process ends.
pub fn remove_token() {
    QUITTING.store(true, Ordering::SeqCst);
    let pending = TOKEN_FILE.lock().map(|file| file.is_some()).unwrap_or(false);
    let mut settled = true;
    if pending && let Ok(done) = TOKEN_STEP_DONE.0.lock() {
        settled = TOKEN_STEP_DONE.1.wait_timeout_while(done, TOKEN_SETTLE_LIMIT, |done| !*done).is_ok_and(|(_, wait)| !wait.timed_out());
    }
    if settled {
        discard_token();
    } else {
        // The step is still running: remove what it has written so far, and keep the path so the
        // control thread removes the file too if it finishes before the process ends.
        let file = TOKEN_FILE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(path) = file.as_ref() {
            soundcraft_automation::control_token::remove(path);
        }
    }
}

/// Give up this run's token file: the path is taken and the file removed while the lock is held, so
/// a token made once the app is quitting leaves no file and a failed run keeps none either. A run
/// whose token could not be made thus leaves nothing for a later quit to remove, and a run that
/// takes that port keeps its own token file.
fn discard_token() {
    let mut file = TOKEN_FILE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(path) = file.take() {
        soundcraft_automation::control_token::remove(&path);
    }
}

/// How often the control thread tries to make its token: the owner-only helper (PowerShell on
/// Windows, `whoami` on macOS) has its own time limit and can miss it on a loaded machine (#3801).
/// The wait before the second try is [`TOKEN_RETRY_START`], then twice as long before each later one.
/// A failure that can't recover (the folder or the old token file, see `IssueError`) isn't tried again.
const TOKEN_ATTEMPTS: usize = 4;
const TOKEN_RETRY_START: Duration = Duration::from_secs(1);

/// Make this run's token with `issue`, trying again after a failure while attempts are left (`attempts`
/// in all). The error of the last attempt is returned when every one failed; a failure that
/// can't recover (`retry` false) ends it at once, without the waits. No attempt starts once `stop`
/// is true. `wait` is called before every later attempt.
fn make_token(
    attempts: usize,
    delay: Duration,
    stop: impl Fn() -> bool,
    mut issue: impl FnMut() -> Result<(PathBuf, String), IssueError>,
    mut wait: impl FnMut(Duration),
) -> Result<(PathBuf, String), String> {
    let mut pause = delay;
    let mut attempt = 1;
    loop {
        if stop() {
            return Err("the app is quitting".to_string());
        }
        match issue() {
            Ok(issued) => return Ok(issued),
            Err(e) if attempt >= attempts || !e.retry => return Err(e.message),
            Err(e) => {
                log::warn!("control token attempt {attempt}/{attempts} failed, trying again in {pause:?}: {e}");
                wait(pause);
                pause = pause.saturating_mul(2);
                attempt += 1;
            }
        }
    }
}

/// Sleep for `delay`, returning early once the app is quitting, so a quit doesn't wait out the
/// pause before the next token attempt.
fn sleep_unless_quitting(delay: Duration) {
    const SLICE: Duration = Duration::from_millis(50);
    let start = Instant::now();
    while !QUITTING.load(Ordering::SeqCst) {
        let Some(left) = delay.checked_sub(start.elapsed()) else { return };
        std::thread::sleep(SLICE.min(left));
    }
}

/// Bind the loopback control listener and return the request receiver. Port 0 picks a free one and the actual port is
/// printed, then the file holding this run's token (in the settings folder `settings`, or the temp folder without
/// one). The token is made on the control thread, so a slow token helper doesn't hold up the window that calls this,
/// and a failed attempt is tried again before the channel is given up ([`TOKEN_ATTEMPTS`]). Bind, token or spawn
/// failures are logged instead of panicking; without a token nothing is served.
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
    // The token is made in the thread, which announces the server only once it has one. Its file is
    // kept here from the start, so a quit that lands before or while it is made removes it.
    if let Ok(mut file) = TOKEN_FILE.lock() {
        *file = Some(soundcraft_automation::control_token::token_file(settings, actual));
    }
    let settings = settings.map(Path::to_path_buf);
    let spawned = std::thread::Builder::new().name("soundcraft-control".into()).spawn(move || {
        let settle = Settle::start();
        let issued = make_token(
            TOKEN_ATTEMPTS,
            TOKEN_RETRY_START,
            || QUITTING.load(Ordering::SeqCst),
            || soundcraft_automation::control_token::issue(settings.as_deref(), actual),
            sleep_unless_quitting,
        );
        // `settle` stays until the announcement below is out, so a quit that lands after the last
        // check waits for it and removes the file after it, never before.
        let (token_file, token) = match issued {
            Ok(issued) => issued,
            Err(_) if QUITTING.load(Ordering::SeqCst) => {
                discard_token();
                log::info!("control server not started: the app quit while its token was made");
                return;
            }
            Err(e) => {
                discard_token();
                log::error!("control server not started: cannot make its token: {e}");
                println!("SOUNDCRAFT_CONTROL_ERROR={}", e.replace(['\r', '\n'], " "));
                return;
            }
        };
        if QUITTING.load(Ordering::SeqCst) {
            discard_token();
            log::info!("control server not started: the app quit while its token was made");
            return;
        }
        log::info!("control server listening on 127.0.0.1:{actual}; token in {}", token_file.display());
        println!("SOUNDCRAFT_CONTROL_PORT={actual}");
        println!("SOUNDCRAFT_CONTROL_TOKEN_FILE={}", token_file.display());
        drop(settle);
        let token: Arc<str> = token.into();
        accept_loop(listener, tx, ctx, token, LIMITS);
    });
    if let Err(e) = spawned {
        log::error!("control thread failed: {e}");
        remove_token();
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

/// Sign the connection in with `token` ([`sign_in`]), then answer newline-delimited JSON requests: bound each line,
/// forward it to the UI thread and wait [`REPLY_TIMEOUT`] for the reply (a request still queued then never runs), and stop at EOF, invalid UTF-8, a closed request queue, a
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
                let (req, rrx) = ControlRequest::new(method, params);
                let dispatch = req.dispatch.clone();
                match tx.try_send(req) {
                    Ok(()) => {
                        // The root logic tick drains this queue, even during a separate Mix or video pass.
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                        let mut r = rrx
                            .recv_timeout(limits.reply)
                            .unwrap_or_else(|why| json!({"ok": false, "error": no_reply(&dispatch, why, limits.reply)}));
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

/// What a client is told whose request got no reply: whether it still can run. After `waited` that is a shared text,
/// which names the agents channel's shorter deadline.
fn no_reply(dispatch: &Dispatch, why: RecvTimeoutError, waited: Duration) -> String {
    let told = dispatch.give_up();
    match why {
        RecvTimeoutError::Timeout => {
            let [shared, waited] = [REPLY_DEADLINE, waited].map(|d| format!("{}s", d.as_secs()));
            told.replacen(&shared, &waited, 1)
        }
        // The app let go of the request, as it does when it quits: nothing was waited for.
        RecvTimeoutError::Disconnected if told == expired_error() => "not run: the app dropped the request before it started".into(),
        RecvTimeoutError::Disconnected => "no reply: the app dropped the request after it had started, so it may have applied".into(),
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

    /// A token step that failed once, as the owner-only helper does when it misses its time limit
    /// on a loaded machine (#3801), is tried again and the server gets its token; one that keeps
    /// failing is given up on after the last attempt, with that attempt's error.
    #[test]
    fn a_failed_token_attempt_is_tried_again_and_a_lasting_failure_gives_its_last_error() {
        let mut outcomes =
            [Err(IssueError { message: "timed out".to_string(), retry: true }), Ok((PathBuf::from("token"), "abc".to_string()))].into_iter();
        let mut waits = Vec::new();
        let made = make_token(TOKEN_ATTEMPTS, Duration::from_millis(5), || false, || outcomes.next().unwrap(), |d| waits.push(d));
        assert_eq!(made, Ok((PathBuf::from("token"), "abc".to_string())));
        assert_eq!(waits, vec![Duration::from_millis(5)], "later attempts wait, the successful one does not");

        let attempts = std::cell::Cell::new(0);
        let mut waits = Vec::new();
        let failed = make_token(
            TOKEN_ATTEMPTS,
            Duration::from_millis(5),
            || false,
            || {
                attempts.set(attempts.get() + 1);
                Err(IssueError { message: format!("attempt {}", attempts.get()), retry: true })
            },
            |d| waits.push(d),
        );
        assert_eq!(failed, Err(format!("attempt {TOKEN_ATTEMPTS}")));
        assert_eq!(attempts.get(), TOKEN_ATTEMPTS);
        assert_eq!(waits, vec![Duration::from_millis(5), Duration::from_millis(10), Duration::from_millis(20)]);

        let attempts = std::cell::Cell::new(0);
        let mut waits = Vec::new();
        let lasting = make_token(
            TOKEN_ATTEMPTS,
            Duration::from_millis(5),
            || false,
            || {
                attempts.set(attempts.get() + 1);
                Err(IssueError { message: "cannot make the folder".to_string(), retry: false })
            },
            |d| waits.push(d),
        );
        assert_eq!(lasting, Err("cannot make the folder".to_string()));
        assert_eq!(attempts.get(), 1, "a failure that can't recover is not tried again");
        assert!(waits.is_empty(), "and is not waited out");
    }

    /// A quit waits for a token step still running before it removes the token file, so a file the
    /// step writes as the app quits is removed too; and once quitting, no later attempt starts
    /// (#4137 review).
    #[test]
    fn a_quit_waits_for_a_token_step_in_flight_and_stops_later_attempts() {
        let dir = std::env::temp_dir().join(format!("soundcraft-token-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let token_file = dir.join("control.token");
        if let Ok(mut file) = TOKEN_FILE.lock() {
            *file = Some(token_file.clone());
        }

        let started = std::sync::Arc::new(std::sync::Barrier::new(2));
        let written = token_file.clone();
        let step_started = started.clone();
        let step = std::thread::spawn(move || {
            let _settle = Settle::start();
            step_started.wait();
            std::thread::sleep(Duration::from_millis(100));
            std::fs::write(&written, "abc").unwrap();
        });
        started.wait();
        remove_token();
        step.join().unwrap();
        assert!(!token_file.exists(), "a file the step in flight wrote is removed before cleanup ends");

        QUITTING.store(false, Ordering::SeqCst);
        let tries = std::cell::Cell::new(0);
        let made = make_token(
            TOKEN_ATTEMPTS,
            Duration::from_millis(1),
            || QUITTING.load(Ordering::SeqCst),
            || {
                tries.set(tries.get() + 1);
                QUITTING.store(true, Ordering::SeqCst);
                Err(IssueError { message: "timed out".to_string(), retry: true })
            },
            |_| {},
        );
        assert_eq!(made, Err("the app is quitting".to_string()));
        assert_eq!(tries.get(), 1, "no attempt starts once the app is quitting");

        let waited = Instant::now();
        sleep_unless_quitting(Duration::from_secs(5));
        assert!(waited.elapsed() < Duration::from_secs(1), "the pause before the next attempt ends at once on a quit");

        QUITTING.store(false, Ordering::SeqCst);
        std::fs::write(&token_file, "abc").unwrap();
        if let Ok(mut file) = TOKEN_FILE.lock() {
            *file = Some(token_file.clone());
        }
        QUITTING.store(true, Ordering::SeqCst);
        discard_token();
        assert!(!token_file.exists(), "a token made as the app quits is removed by the control thread");

        QUITTING.store(false, Ordering::SeqCst);
        if let Ok(mut file) = TOKEN_FILE.lock() {
            *file = Some(token_file.clone());
        }
        discard_token();
        std::fs::write(&token_file, "another run").unwrap();
        remove_token();
        assert!(token_file.exists(), "a run whose token failed leaves another run's token file alone");

        QUITTING.store(false, Ordering::SeqCst);
        std::fs::remove_dir_all(&dir).unwrap();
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

    /// The control server on a loopback port and the requests it queues for the UI; connections
    /// sign in with [`TOKEN`] within `limits`.
    fn serve_queue(limits: Limits) -> (std::net::SocketAddr, Receiver<ControlRequest>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = sync_channel::<ControlRequest>(MAX_QUEUED_REQUESTS);
        std::thread::spawn(move || accept_loop(listener, tx, egui::Context::default(), TOKEN.into(), limits));
        (addr, rx)
    }

    /// A stand-in UI that echoes the method of each request.
    fn echo(rx: Receiver<ControlRequest>) {
        std::thread::spawn(move || {
            for req in rx {
                let _ = req.reply.send(json!({"ok": true, "method": req.method}));
            }
        });
    }

    /// [`serve_queue`] with the stand-in UI ([`echo`]) answering.
    fn serve_echo_with(limits: Limits) -> std::net::SocketAddr {
        let (addr, rx) = serve_queue(limits);
        echo(rx);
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

    #[test]
    fn a_request_during_a_secondary_pass_wakes_the_root_and_needs_no_paint() {
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = sync_channel(MAX_QUEUED_REQUESTS);
        let server = ctx.clone();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            serve(stream, tx, server, TOKEN, LIMITS);
        });
        let mut app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default()).with_control(rx);
        let mut client = signed_in(addr);
        let child = egui::ViewportId::from_hash_of("mix");
        let mut input = egui::RawInput { viewport_id: child, ..Default::default() };
        input.viewports.insert(child, egui::ViewportInfo { parent: Some(egui::ViewportId::ROOT), ..Default::default() });
        let _ = ctx.run_logic(&egui::RawInput::default(), |_| {});
        ctx.begin_pass(egui::RawInput::default());
        let _ = ctx.run_logic(&input, |_| {});
        ctx.begin_pass(input);
        let (wake, targets) = std::sync::mpsc::channel();
        ctx.set_request_repaint_callback(move |info| {
            let _ = wake.send(info.viewport_id);
        });
        writeln!(client, "{}", json!({"id": 1, "method": "ui.inspect", "params": {}})).unwrap();
        assert_eq!(targets.recv_timeout(Duration::from_secs(5)).unwrap(), egui::ViewportId::ROOT);
        ctx.end_pass().textures_delta.clear();
        ctx.end_pass().textures_delta.clear();
        // A covered window may get only the framework's logic tick.
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
        let mut line = String::new();
        BufReader::new(client).read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["ok"], true, "{reply}");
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

    /// A request the UI did not take in time is answered as not run and can no longer start, so a
    /// client may send it again; the connection serves the requests after it.
    #[test]
    fn a_request_nobody_serves_in_time_is_not_run() {
        let (addr, rx) = serve_queue(Limits { reply: Duration::from_millis(200), ..LIMITS });
        let c = signed_in(addr);
        let mut r = BufReader::new(c.try_clone().unwrap());
        let mut ask = |id: u64| {
            writeln!(&c, "{}", json!({"id": id, "method": "ping"})).unwrap();
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["id"].as_u64(), Some(id), "{line}");
            v
        };
        let v = ask(1);
        assert_eq!(v["ok"], false, "{v}");
        assert!(v["error"].as_str().is_some_and(|e| e.starts_with("timeout") && e.contains("not run")), "{v}");
        let late = rx.recv().unwrap();
        assert!(!late.dispatch.start(), "the UI would still run a request its client was told is not run");
        echo(rx);
        // On a slow machine the stand-in UI can miss the short deadline too: ask until it answers.
        assert!((2..100).any(|id| ask(id)["ok"] == true), "the connection serves nothing after a timeout");
    }

    /// A timeout names the time this channel waited, whether the request had started or not.
    #[test]
    fn a_timeout_names_how_long_the_client_waited() {
        for started in [false, true] {
            let dispatch = Dispatch::default();
            assert!(!started || dispatch.start());
            let told = no_reply(&dispatch, RecvTimeoutError::Timeout, REPLY_TIMEOUT);
            assert!(told.starts_with("timeout") && told.contains("90s") && !told.contains("60s"), "started: {started}: {told}");
        }
    }

    /// A request the app lets go of without a reply, as when it quits, is answered then, and not as timed out.
    #[test]
    fn a_dropped_request_is_not_answered_as_timed_out() {
        let (addr, rx) = serve_queue(LIMITS);
        let c = signed_in(addr);
        let mut r = BufReader::new(c.try_clone().unwrap());
        for started in [false, true] {
            writeln!(&c, "{}", json!({"id": 1, "method": "ping"})).unwrap();
            let req = rx.recv().unwrap();
            assert!(!started || req.dispatch.start());
            drop(req);
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            let told = v["error"].as_str().unwrap();
            assert!(!told.contains("timeout") && told.contains("not run") != started, "started: {started}: {told}");
        }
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
