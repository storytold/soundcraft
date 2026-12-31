//! The page of the phone mixer and its two-way link, over plain HTTP on the local network: only what [`super`] offers, only
//! to addresses of the network the computer is on, and past the pairing page only to phones that were paired.

use super::{Do, Phone, Texts};
use craft_automation::security;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

const PAGE: &str = include_str!("page.html");
const SCRIPT: &str = include_str!("page.js");
const STYLE: &str = include_str!("page.css");
const ICON: &[u8] = include_bytes!("../../../../assets/app-icon/hicolor/256x256/apps/io.github.declic29.orion-studio.png");
const COOKIE: &str = "orion_phone";

/// Connections served at once: a browser opens a few for each phone.
const MOST_CONNECTIONS: usize = 40;
const MOST_HEAD: u64 = 16 * 1024;
const MOST_BODY: usize = 16 * 1024;
/// What phones may have sent since the app last looked.
const MOST_WAITING: usize = 2048;
/// Wrong codes in a row before the code changes.
const TRIES: u32 = 5;
const MOST_PHONES: usize = 16;

/// The pairing code, while the window that shows it is open.
#[derive(Default)]
pub(super) struct Pairing {
    pub(super) code: Option<String>,
    /// The headphone mix that the code opens, or the whole console.
    pub(super) whose: Option<String>,
    wrong: u32,
}

impl Pairing {
    pub(super) fn new(whose: Option<String>) -> Pairing {
        Pairing { code: new_code(), whose, wrong: 0 }
    }
}

/// What the app shows the phones, as it was last told to them.
#[derive(Default, Clone)]
struct Published {
    state: (u64, Arc<str>),
    meters: (u64, Arc<str>),
}

#[derive(Default)]
pub(super) struct Shared {
    /// By the headphone mix they are of; the whole console's without one.
    published: Mutex<BTreeMap<Option<String>, Published>>,
    changed: Condvar,
    pub(super) waiting: Mutex<Vec<(String, Do)>>,
    pub(super) pairing: Mutex<Pairing>,
    pub(super) phones: Mutex<Vec<Phone>>,
    /// The phones that look at the page now, by their place in `phones`' tokens.
    pub(super) watching: Mutex<Vec<String>>,
    pub(super) texts: Mutex<Texts>,
    stop: AtomicBool,
    open: AtomicUsize,
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// What the phones of `whose` headphones, or of the console, are to show.
    pub(super) fn tell(&self, whose: Option<&str>, state: &str, meters: &str) {
        let mut all = lock(&self.published);
        let now = all.entry(whose.map(str::to_owned)).or_default();
        let mut told = false;
        for (held, new) in [(&mut now.state, state), (&mut now.meters, meters)] {
            if &*held.1 != new {
                *held = (held.0 + 1, new.into());
                told = true;
            }
        }
        if told {
            self.changed.notify_all();
        }
    }

    /// The paired phone behind `token`, by its place.
    fn phone(&self, token: &str) -> Option<(usize, String)> {
        let hash = hash(token);
        lock(&self.phones).iter().position(|p| p.token == hash).map(|i| (i, hash))
    }

    /// Pairs a phone that knows the code, in the place of the pairing it had `before`. The code is used up.
    fn pair(&self, code: &str, name: &str, before: Option<&str>) -> Option<String> {
        let mut pairing = lock(&self.pairing);
        let right = pairing.code.as_deref()?;
        if right != code.trim() {
            pairing.wrong += 1;
            if pairing.wrong >= TRIES {
                *pairing = Pairing::new(pairing.whose.take());
            }
            return None;
        }
        let token = new_token()?;
        let mut phones = lock(&self.phones);
        phones.retain(|p| Some(p.token.as_str()) != before);
        if phones.len() >= MOST_PHONES {
            return None;
        }
        let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
        phones.push(Phone { name, token: hash(&token), headphones: pairing.whose.clone() });
        *pairing = Pairing::new(pairing.whose.take());
        Some(token)
    }
}

fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn new_token() -> Option<String> {
    security::generate_token().inspect_err(|e| log::error!("phone mixer: no random numbers: {e}")).ok()
}

/// Six digits.
pub(super) fn new_code() -> Option<String> {
    let number = u64::from_str_radix(new_token()?.get(..15)?, 16).ok()?;
    Some(format!("{:06}", number % 1_000_000))
}

/// Whether `ip` is of a home or studio network, or this computer.
fn local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|ip| local(IpAddr::V4(ip))),
    }
}

/// This computer's addresses on local networks, the one it reaches others by first. Nothing is sent to find them.
pub(super) fn addresses() -> Vec<Ipv4Addr> {
    let leading = || {
        let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
        Some(socket.local_addr().ok()?.ip())
    };
    let name = std::env::var("COMPUTERNAME").or_else(|_| std::fs::read_to_string("/etc/hostname")).unwrap_or_default();
    let named = std::net::ToSocketAddrs::to_socket_addrs(&(name.trim(), 0)).into_iter().flatten().map(|a| a.ip());
    let mut found = Vec::new();
    for ip in leading().into_iter().chain(named) {
        if let IpAddr::V4(ip) = ip
            && ip.is_private()
            && !found.contains(&ip)
        {
            found.push(ip);
        }
    }
    found
}

pub(super) struct Server {
    pub(super) shared: Arc<Shared>,
    pub(super) port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.changed.notify_all();
    }
}

impl Server {
    /// Listens on `port`, or on one of the next when it is taken.
    pub(super) fn start(port: u16, shared: Arc<Shared>, ctx: egui::Context) -> Result<Server, String> {
        let mut trouble = String::new();
        for port in (port..port.saturating_add(10)).chain((port == 0).then_some(0)) {
            match TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).and_then(|l| Ok((l.set_nonblocking(true), l.local_addr()?.port(), l))) {
                Ok((Ok(()), port, listener)) => {
                    let to = Arc::clone(&shared);
                    std::thread::Builder::new().name("phone-mixer".into()).spawn(move || accept(&listener, &to, &ctx)).map_err(|e| e.to_string())?;
                    return Ok(Server { shared, port });
                }
                Ok((Err(e), ..)) | Err(e) => trouble = e.to_string(),
            }
        }
        Err(trouble)
    }
}

/// A connection's place, given back when it ends.
struct Slot(Arc<Shared>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

fn accept(listener: &TcpListener, shared: &Arc<Shared>, ctx: &egui::Context) {
    while !shared.stop.load(Ordering::SeqCst) {
        let Ok((stream, peer)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(40));
            continue;
        };
        let slot = Slot(Arc::clone(shared));
        if shared.open.fetch_add(1, Ordering::SeqCst) >= MOST_CONNECTIONS || !local(peer.ip()) {
            continue;
        }
        let ctx = ctx.clone();
        let served = std::thread::Builder::new().name("phone-mixer-link".into()).spawn(move || {
            if let Err(e) = serve(&stream, &slot.0, &ctx) {
                log::debug!("phone mixer: {peer}: {e}");
            }
        });
        if let Err(e) = served {
            log::warn!("phone mixer: {e}");
        }
    }
}

struct Request {
    method: String,
    path: String,
    host: String,
    cookie: Option<String>,
    /// The page's own requests carry it; a page of another site can't.
    own: bool,
    body: Vec<u8>,
}

/// The next request, `None` when the other side is done.
fn read(from: &mut BufReader<&TcpStream>) -> std::io::Result<Option<Request>> {
    let bad = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_owned());
    let mut head = from.by_ref().take(MOST_HEAD);
    let mut line = String::new();
    if head.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let mut words = line.split_whitespace();
    let (Some(method), Some(path)) = (words.next(), words.next()) else { return Err(bad("no request")) };
    let mut r = Request { method: method.into(), path: path.into(), host: String::new(), cookie: None, own: false, body: Vec::new() };
    let mut length = 0;
    loop {
        line.clear();
        if head.read_line(&mut line)? == 0 {
            return Err(bad("the head is cut off"));
        }
        let Some((name, value)) = line.trim_end().split_once(':') else { break };
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "host" => r.host = value.into(),
            "content-length" => length = value.parse().map_err(|_| bad("length"))?,
            "transfer-encoding" => return Err(bad("no chunks")),
            "x-orion" => r.own = true,
            "cookie" => {
                let token = |c: &str| c.trim().strip_prefix(COOKIE)?.strip_prefix('=').map(str::to_owned);
                r.cookie = value.split(';').find_map(token);
            }
            _ => {}
        }
    }
    if length > MOST_BODY {
        return Err(bad("too long"));
    }
    r.body.resize(length, 0);
    from.read_exact(&mut r.body)?;
    Ok(Some(r))
}

const SAFE: &str = "X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\n\
    Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self'; connect-src 'self'; manifest-src 'self'; frame-ancestors 'none'; base-uri 'none'\r\n";

fn answer(mut to: &TcpStream, status: &str, kind: &str, more: &str, body: &[u8]) -> std::io::Result<()> {
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n{SAFE}{more}\r\n", body.len());
    to.write_all(head.as_bytes())?;
    to.write_all(body)
}

#[derive(Deserialize)]
struct Ask {
    code: String,
    #[serde(default)]
    name: String,
}

/// The page in the app's language.
fn page(shared: &Shared) -> String {
    let texts = lock(&shared.texts);
    let words = serde_json::to_string(&texts.words).unwrap_or_default();
    // In an attribute, so that the page needs no script of its own.
    let words = words.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
    PAGE.replace("{lang}", &texts.language).replace("{words}", &words)
}

fn serve(stream: &TcpStream, shared: &Arc<Shared>, ctx: &egui::Context) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let here = stream.local_addr()?;
    let mut from = BufReader::new(stream);
    while let Some(r) = read(&mut from)? {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        // Only by the address itself: another site's name that leads here is refused.
        if r.host.parse::<SocketAddr>().ok() != Some(SocketAddr::new(plain(here.ip()), here.port())) {
            return answer(stream, "421 Misdirected Request", "text/plain", "Connection: close\r\n", b"");
        }
        let phone = r.cookie.as_deref().and_then(|t| shared.phone(t));
        match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/") => answer(stream, "200 OK", "text/html; charset=utf-8", "", page(shared).as_bytes())?,
            ("GET", "/page.js") => answer(stream, "200 OK", "text/javascript; charset=utf-8", "", SCRIPT.as_bytes())?,
            ("GET", "/page.css") => answer(stream, "200 OK", "text/css; charset=utf-8", "", STYLE.as_bytes())?,
            ("GET", "/icon.png" | "/favicon.ico") => answer(stream, "200 OK", "image/png", "", ICON)?,
            ("GET", "/app.webmanifest") => answer(stream, "200 OK", "application/manifest+json", "", MANIFEST.as_bytes())?,
            ("GET", "/paired") => answer(stream, if phone.is_some() { "200 OK" } else { "401 Unauthorized" }, "text/plain", "", b"")?,
            ("POST", "/pair") if r.own => {
                let paired =
                    serde_json::from_slice::<Ask>(&r.body).ok().and_then(|a| shared.pair(&a.code, &a.name, phone.as_ref().map(|(_, h)| h.as_str())));
                ctx.request_repaint();
                match paired {
                    Some(token) => {
                        let cookie = format!("Set-Cookie: {COOKIE}={token}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Strict\r\n");
                        answer(stream, "200 OK", "text/plain", &cookie, b"")?;
                    }
                    None => {
                        std::thread::sleep(Duration::from_millis(700));
                        answer(stream, "403 Forbidden", "text/plain", "", b"")?;
                    }
                }
            }
            (_, "/events" | "/do") if phone.is_none() => answer(stream, "401 Unauthorized", "text/plain", "", b"")?,
            ("GET", "/events") => {
                if let Some((_, hash)) = phone {
                    return events(stream, shared, ctx, hash);
                }
            }
            ("POST", "/do") if r.own => {
                let (Some((_, token)), Ok(asked)) = (phone, serde_json::from_slice::<Vec<Do>>(&r.body)) else {
                    answer(stream, "400 Bad Request", "text/plain", "", b"")?;
                    continue;
                };
                let mut waiting = lock(&shared.waiting);
                let room = MOST_WAITING.saturating_sub(waiting.len());
                waiting.extend(asked.into_iter().take(room).map(|d| (token.clone(), d)));
                drop(waiting);
                ctx.request_repaint();
                answer(stream, "200 OK", "text/plain", "", b"")?;
            }
            _ => answer(stream, "404 Not Found", "text/plain", "", b"")?,
        }
    }
    Ok(())
}

fn plain(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

/// A phone that looks, for as long as it does.
struct Watch<'a>(&'a Shared, String);

impl Drop for Watch<'_> {
    fn drop(&mut self) {
        let mut all = lock(&self.0.watching);
        if let Some(i) = all.iter().position(|h| *h == self.1) {
            all.swap_remove(i);
        }
    }
}

/// Tells the phone every change until it goes away, or is no longer paired.
fn events(mut to: &TcpStream, shared: &Shared, ctx: &egui::Context, hash: String) -> std::io::Result<()> {
    to.write_all(
        format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n{SAFE}\r\n").as_bytes(),
    )?;
    lock(&shared.watching).push(hash.clone());
    let watch = Watch(shared, hash);
    ctx.request_repaint();
    let (mut state, mut meters) = (0, 0);
    let mut showing = None;
    loop {
        // One that is no longer paired is out, and one whose headphone mix got another name goes on with it.
        let Some(whose) = lock(&shared.phones).iter().find(|p| p.token == watch.1).map(|p| p.headphones.clone()) else { return Ok(()) };
        if showing.as_ref() != Some(&whose) {
            (state, meters) = (0, 0);
            showing = Some(whose.clone());
        }
        let now = {
            let held = lock(&shared.published);
            let same = |all: &mut BTreeMap<Option<String>, Published>| {
                all.get(&whose).is_none_or(|p| p.state.0 == state && p.meters.0 == meters) && !shared.stop.load(Ordering::SeqCst)
            };
            let held = shared.changed.wait_timeout_while(held, Duration::from_secs(3), same).unwrap_or_else(PoisonError::into_inner).0;
            held.get(&whose).cloned().unwrap_or_default()
        };
        if shared.stop.load(Ordering::SeqCst) || !lock(&shared.phones).iter().any(|p| p.token == watch.1) {
            return Ok(());
        }
        let mut out = String::new();
        if now.state.0 != state {
            state = now.state.0;
            out += &format!("event: s\ndata: {}\n\n", now.state.1);
        }
        if now.meters.0 != meters {
            meters = now.meters.0;
            out += &format!("event: m\ndata: {}\n\n", now.meters.1);
        }
        // Nothing new for a while: a word all the same, to notice a phone that is gone.
        to.write_all(if out.is_empty() { b": \n\n" } else { out.as_bytes() })?;
    }
}

const MANIFEST: &str = r##"{"name":"Orion-Studio","short_name":"Orion","start_url":"/","display":"standalone","background_color":"#141416","theme_color":"#141416","icons":[{"src":"/icon.png","sizes":"256x256","type":"image/png"}]}"##;
