//! Audio endpoint arrivals, while SoundCraft waits for a device that went away.
//!
//! Some drivers stay listed, and open, while the interface behind them is unplugged: ASIO4ALL
//! keeps calling back with exact zeros, and plugging the interface back in reaches neither its
//! stream nor SoundCraft (Windows, TASCAM Model 12). What does change is the system's list of
//! audio endpoints: the interface's own endpoints leave it on unplug and come back on replug. An
//! [`EndpointWatch`] notices an endpoint that was not there before, so the wait can look for the
//! device again at once instead of at its next retry.
//!
//! On Windows the list is the WASAPI endpoint list, read through cpal on a thread of its own
//! every [`POLL`]: listing endpoints loads no ASIO driver and opens no stream. The workspace
//! forbids `unsafe` code, which a registered device notification (`CM_Register_Notification` or
//! `IMMNotificationClient`) would need here. Elsewhere there is no watch, and the wait's own
//! retries find the device.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// How often the endpoint list is read while a watch runs.
pub const POLL: Duration = Duration::from_secs(1);

/// Counts audio endpoint arrivals on a thread of its own until dropped.
pub struct EndpointWatch {
    arrivals: Arc<AtomicU64>,
    seen: u64,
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

    /// Watch the names `list` returns (`None` when it could not list), read every `every`: an
    /// arrival is a name listed more times than in the last list read.
    pub fn with_lister(mut list: impl FnMut() -> Option<Vec<String>> + Send + 'static, every: Duration) -> EndpointWatch {
        let arrivals = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (count, done) = (Arc::clone(&arrivals), Arc::clone(&stop));
        let spawned = std::thread::Builder::new().name("audio endpoint watch".into()).spawn(move || {
            let mut before = list();
            while !done.load(Ordering::Relaxed) {
                std::thread::sleep(every);
                if done.load(Ordering::Relaxed) {
                    break;
                }
                let now = list();
                if arrived(before.as_deref(), now.as_deref()) {
                    count.fetch_add(1, Ordering::Relaxed);
                }
                if now.is_some() {
                    before = now;
                }
            }
        });
        if let Err(e) = spawned {
            log::warn!("audio endpoint watch did not start: {e}");
        }
        EndpointWatch { arrivals, seen: 0, stop }
    }

    /// Whether an endpoint arrived since the last call (or the start).
    pub fn arrived(&mut self) -> bool {
        let now = self.arrivals.load(Ordering::Relaxed);
        let new = now != self.seen;
        self.seen = now;
        new
    }
}

impl Drop for EndpointWatch {
    fn drop(&mut self) {
        // The thread ends after its current sleep.
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Whether the list `now` holds a name more times than `before` did. A list that could not be
/// read is no arrival.
fn arrived(before: Option<&[String]>, now: Option<&[String]>) -> bool {
    let (Some(before), Some(now)) = (before, now) else { return false };
    now.iter().any(|name| now.iter().filter(|n| *n == name).count() > before.iter().filter(|n| *n == name).count())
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
    use super::{EndpointWatch, arrived};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn an_arrival_is_an_endpoint_that_was_not_listed() {
        let speakers = names(&["Speakers (Realtek)"]);
        let model12 = names(&["Speakers (Realtek)", "Line (Model 12)", "Line (Model 12)"]);
        assert!(arrived(Some(&speakers), Some(&model12)), "the Model 12 plugged in");
        assert!(!arrived(Some(&model12), Some(&speakers)), "unplugged: a removal is no arrival");
        assert!(!arrived(Some(&model12), Some(&model12)));
        assert!(arrived(Some(&model12[..2]), Some(&model12)), "a second endpoint of the same name");
        assert!(!arrived(None, Some(&model12)), "no list before: nothing to compare");
        assert!(!arrived(Some(&speakers), None), "a list that could not be read");
    }

    #[test]
    fn a_watch_counts_arrivals_once() {
        let list = Arc::new(Mutex::new(names(&["Speakers"])));
        let shared = Arc::clone(&list);
        let mut watch = EndpointWatch::with_lister(move || Some(shared.lock().unwrap().clone()), Duration::from_millis(5));
        std::thread::sleep(Duration::from_millis(30));
        assert!(!watch.arrived());
        list.lock().unwrap().push("Line (Model 12)".into());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !watch.arrived() {
            assert!(std::time::Instant::now() < deadline, "the arrival was not seen");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(30));
        assert!(!watch.arrived(), "told once");
    }
}
