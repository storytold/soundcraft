//! The system's audio endpoints, watched for the interfaces behind an ASIO driver that wraps
//! others.
//!
//! Some drivers stay listed, and open, while the interface behind them is unplugged: ASIO4ALL
//! keeps calling back with exact zeros, or stops calling back, and plugging the interface back in
//! reaches neither its stream nor SoundCraft (Windows, TASCAM Model 12). What does change is the
//! system's list of audio endpoints: the interface's own endpoints leave it on unplug and come back
//! on replug. An [`EndpointWatch`] reads that list, says which endpoints left or arrived, and
//! [`interface_name`] names the interface an endpoint belongs to, so SoundCraft can tell that the
//! interface behind the driver went away or is back.
//!
//! On Windows the list is the WASAPI endpoint list, read through cpal on a thread of its own
//! every [`POLL`]: listing endpoints loads no ASIO driver and opens no stream. The workspace
//! forbids `unsafe` code, which a registered device notification (`CM_Register_Notification` or
//! `IMMNotificationClient`) would need here. Elsewhere there is no watch.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// How often the endpoint list is read while a watch runs.
pub const POLL: Duration = Duration::from_secs(1);

/// The most changes a watch keeps until they are taken: a list that is never looked at does not
/// grow without end.
const KEPT: usize = 64;

/// An endpoint that came into the list or left it (by name; see [`interface_name`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointChange {
    Arrived(String),
    Left(String),
}

/// What a watch's thread found: the list last read (`None` until one could be read) and the
/// changes not taken yet.
#[derive(Default)]
struct Watched {
    list: Option<Vec<String>>,
    changes: Vec<EndpointChange>,
}

/// Reads the system's audio endpoints on a thread of its own until dropped.
pub struct EndpointWatch {
    watched: Arc<Mutex<Watched>>,
    stop: Arc<AtomicBool>,
}

impl EndpointWatch {
    /// Watch the system's audio endpoints: on Windows the WASAPI endpoint list; elsewhere `None`.
    pub fn start() -> Option<EndpointWatch> {
        #[cfg(windows)]
        return Some(EndpointWatch::with_lister(wasapi_endpoints, POLL));
        #[cfg(not(windows))]
        None
    }

    /// Watch the names `list` returns (`None` when it could not list), read now and then every
    /// `every`.
    pub fn with_lister(mut list: impl FnMut() -> Option<Vec<String>> + Send + 'static, every: Duration) -> EndpointWatch {
        let watched = Arc::new(Mutex::new(Watched { list: list(), changes: Vec::new() }));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, done) = (Arc::clone(&watched), Arc::clone(&stop));
        let spawned = std::thread::Builder::new().name("audio endpoint watch".into()).spawn(move || {
            while !done.load(Ordering::Relaxed) {
                std::thread::sleep(every);
                if done.load(Ordering::Relaxed) {
                    break;
                }
                let Some(now) = list() else { continue };
                let mut w = shared.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(before) = &w.list {
                    let found = changes(before, &now);
                    w.changes.extend(found);
                    let over = w.changes.len().saturating_sub(KEPT);
                    w.changes.drain(..over);
                }
                w.list = Some(now);
            }
        });
        if let Err(e) = spawned {
            log::warn!("audio endpoint watch did not start: {e}");
        }
        EndpointWatch { watched, stop }
    }

    /// The endpoints that arrived or left since the last call (or the start), oldest first.
    pub fn changes(&mut self) -> Vec<EndpointChange> {
        std::mem::take(&mut self.watched.lock().unwrap_or_else(PoisonError::into_inner).changes)
    }

    /// The endpoints listed at the last read, or `None` when none could be read yet.
    pub fn list(&self) -> Option<Vec<String>> {
        self.watched.lock().unwrap_or_else(PoisonError::into_inner).list.clone()
    }
}

impl Drop for EndpointWatch {
    fn drop(&mut self) {
        // The thread ends after its current sleep.
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// What changed from the list `before` to the list `now`: a name listed more times now arrived
/// (once for each more), one listed fewer times left.
fn changes(before: &[String], now: &[String]) -> Vec<EndpointChange> {
    let count = |list: &[String], name: &String| list.iter().filter(|n| *n == name).count();
    let mut found = Vec::new();
    let mut seen: Vec<&String> = Vec::new();
    for name in now.iter().chain(before) {
        if seen.contains(&name) {
            continue;
        }
        seen.push(name);
        let (was, is) = (count(before, name), count(now, name));
        found.extend((was..is).map(|_| EndpointChange::Arrived(name.clone())));
        found.extend((is..was).map(|_| EndpointChange::Left(name.clone())));
    }
    found
}

/// The interface an endpoint belongs to, from its name: Windows names an endpoint "Speakers
/// (Model 12)", "Line (2- Model 12)" or "Speakers (Realtek(R) Audio)", the interface in the
/// parentheses after the endpoint's own name, with a "2- " Windows puts before a second one of
/// the same kind. A name without them is its own interface.
pub fn interface_name(endpoint: &str) -> String {
    let inner = last_parenthesized(endpoint).unwrap_or(endpoint);
    let numbered = inner.split_once("- ").filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    numbered.map_or(inner, |(_, rest)| rest).trim().to_string()
}

/// What the parentheses that end `name` hold, with any parentheses inside them: "Realtek(R)
/// Audio" of "Speakers (Realtek(R) Audio)". `None` when it does not end in a closed pair after
/// something else.
fn last_parenthesized(name: &str) -> Option<&str> {
    let body = name.strip_suffix(')')?;
    let mut depth = 1;
    for (at, c) in body.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    let inner = &body[at + 1..];
                    return (at > 0 && !inner.trim().is_empty()).then_some(inner);
                }
            }
            _ => {}
        }
    }
    None
}

/// The names of the WASAPI endpoints, input and output (the active ones: an unplugged
/// interface's endpoints are not active).
#[cfg(windows)]
fn wasapi_endpoints() -> Option<Vec<String>> {
    use cpal::traits::HostTrait;
    let host = cpal::host_from_id(cpal::HostId::Wasapi).ok()?;
    Some(host.devices().ok()?.filter_map(|d| crate::devices::device_name(&d)).collect())
}

#[cfg(test)]
mod tests {
    use super::{EndpointChange, EndpointWatch, changes, interface_name};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn an_arrival_is_an_endpoint_that_was_not_listed_and_a_departure_one_that_was() {
        let speakers = names(&["Speakers (Realtek)"]);
        let model12 = names(&["Speakers (Realtek)", "Line (Model 12)", "Line (Model 12)"]);
        let line = || "Line (Model 12)".to_string();
        assert_eq!(changes(&speakers, &model12), [EndpointChange::Arrived(line()), EndpointChange::Arrived(line())], "the Model 12 plugged in");
        assert_eq!(changes(&model12, &speakers), [EndpointChange::Left(line()), EndpointChange::Left(line())], "unplugged");
        assert_eq!(changes(&model12, &model12), []);
        assert_eq!(changes(&model12[..2], &model12), [EndpointChange::Arrived(line())], "a second endpoint of the same name");
    }

    #[test]
    fn an_endpoint_is_named_by_its_interface() {
        assert_eq!(interface_name("Line (Model 12)"), "Model 12");
        assert_eq!(interface_name("Speakers (2- Model 12)"), "Model 12", "a second one of the same kind");
        assert_eq!(interface_name("Speakers (Realtek(R) Audio)"), "Realtek(R) Audio");
        assert_eq!(interface_name("Analog (1+2) (RME Fireface UFX)"), "RME Fireface UFX");
        assert_eq!(interface_name("(Model 12)"), "(Model 12)", "nothing before the parentheses");
        assert_eq!(interface_name("Model 12"), "Model 12", "no parentheses: its own interface");
        assert_eq!(interface_name("12- Mixer (3- Model 12)"), "Model 12");
    }

    #[test]
    fn a_watch_tells_each_change_once_and_keeps_the_list() {
        let list = Arc::new(Mutex::new(names(&["Speakers"])));
        let shared = Arc::clone(&list);
        let mut watch = EndpointWatch::with_lister(move || Some(shared.lock().unwrap().clone()), Duration::from_millis(5));
        assert_eq!(watch.list(), Some(names(&["Speakers"])), "read at the start");
        std::thread::sleep(Duration::from_millis(30));
        assert!(watch.changes().is_empty());
        list.lock().unwrap().push("Line (Model 12)".into());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        while seen.is_empty() {
            assert!(std::time::Instant::now() < deadline, "the arrival was not seen");
            std::thread::sleep(Duration::from_millis(5));
            seen = watch.changes();
        }
        assert_eq!(seen, [EndpointChange::Arrived("Line (Model 12)".into())]);
        std::thread::sleep(Duration::from_millis(30));
        assert!(watch.changes().is_empty(), "told once");
        assert_eq!(watch.list(), Some(names(&["Speakers", "Line (Model 12)"])));
    }
}
