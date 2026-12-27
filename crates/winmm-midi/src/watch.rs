//! Which open ports' devices the system reported removed.
//!
//! A port that is removed and created again between two looks at the port list is listed the
//! same way before and after (same name, same interface path), so the list cannot tell that the
//! connection opened before is dead. The system says so as it happens: every device interface
//! that goes away is reported by its path ([`Watch::removed`], from the device notification
//! `ffi` registers). An open connection to a port with that interface path is marked, however
//! soon the port comes back, and stays marked until it is closed.
//!
//! Plain code, so that it is tested on every system.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The interface paths of the open connections, each with the mark of its connection.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    next: u64,
    watched: Vec<(u64, Vec<u16>, Arc<AtomicBool>)>,
}

impl Watch {
    pub(crate) const fn new() -> Watch {
        Watch { next: 0, watched: Vec::new() }
    }

    /// Follow a connection to the port with interface `path`: returns what [`Watch::forget`]
    /// takes and the mark [`Watch::removed`] sets. A port without a path (empty) cannot be
    /// matched to a removal: its mark is never set.
    pub(crate) fn add(&mut self, path: &[u16]) -> (u64, Arc<AtomicBool>) {
        let token = self.next;
        self.next = self.next.wrapping_add(1);
        let mark = Arc::new(AtomicBool::new(false));
        if !path.is_empty() {
            self.watched.push((token, path.to_vec(), Arc::clone(&mark)));
        }
        (token, mark)
    }

    /// Stop following the connection `token` (it is closing).
    pub(crate) fn forget(&mut self, token: u64) {
        self.watched.retain(|(t, ..)| *t != token);
    }

    /// The device interface `path` went away: mark every connection to it. Returns how many.
    pub(crate) fn removed(&mut self, path: &[u16]) -> usize {
        let mut marked = 0;
        for (_, watched, mark) in &self.watched {
            if same_path(watched, path) {
                mark.store(true, Ordering::Release);
                marked += 1;
            }
        }
        marked
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.watched.len()
    }
}

/// Whether two device interface paths name the same interface: Windows compares them without
/// regard to case, and writes the `\\?\` that starts one also as `\\.\` or `\??\`.
fn same_path(a: &[u16], b: &[u16]) -> bool {
    let (a, b) = (without_prefix(a), without_prefix(b));
    !a.is_empty() && a.len() == b.len() && a.iter().zip(b).all(|(x, y)| lower(*x) == lower(*y))
}

fn without_prefix(path: &[u16]) -> &[u16] {
    let prefixes: [&[u8; 4]; 3] = [br"\\?\", br"\\.\", br"\??\"];
    match path.get(..4) {
        Some(head) if prefixes.iter().any(|p| head.iter().zip(p.iter()).all(|(c, b)| *c == u16::from(*b))) => &path[4..],
        _ => path,
    }
}

fn lower(c: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&c) { c + 32 } else { c }
}

#[cfg(test)]
mod tests {
    use super::{Watch, same_path};
    use std::sync::atomic::Ordering;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn a_removal_marks_the_connections_to_that_interface_only() {
        let mut w = Watch::new();
        let (_, kb) = w.add(&wide(r"\\?\swd#midisrv#kb#{e7cce071}"));
        let (_, syn) = w.add(&wide(r"\\?\swd#midisrv#syn#{e7cce071}"));
        // Another device going away (a USB stick) marks nothing.
        assert_eq!(w.removed(&wide(r"\\?\USBSTOR#Disk#1")), 0);
        // The system writes the path in its own case.
        assert_eq!(w.removed(&wide(r"\\?\SWD#MIDISRV#KB#{E7CCE071}")), 1);
        assert!(kb.load(Ordering::Acquire), "KB's connection is dead though KB is listed again at once");
        assert!(!syn.load(Ordering::Acquire));
    }

    #[test]
    fn a_closed_connection_is_not_marked_and_a_port_without_a_path_never_is() {
        let mut w = Watch::new();
        let (token, old) = w.add(&wide(r"\\?\swd#kb"));
        w.forget(token);
        // The port's new connection is followed on its own.
        let (_, new) = w.add(&wide(r"\\?\swd#kb"));
        let (_, legacy) = w.add(&[]);
        assert_eq!(w.len(), 1, "a port without a path is not followed");
        assert_eq!(w.removed(&wide(r"\\?\swd#kb")), 1);
        assert!(!old.load(Ordering::Acquire) && new.load(Ordering::Acquire));
        assert_eq!(w.removed(&[]), 0);
        assert!(!legacy.load(Ordering::Acquire));
    }

    #[test]
    fn every_removal_is_marked_however_soon_the_port_comes_back() {
        // Removed and created again three times between two looks at the list: each connection
        // opened in between is marked by the removal that follows it.
        let mut w = Watch::new();
        for _ in 0..3 {
            let (token, mark) = w.add(&wide(r"\\?\swd#kb"));
            assert!(!mark.load(Ordering::Acquire), "a new connection starts unmarked");
            w.removed(&wide(r"\\?\SWD#KB"));
            assert!(mark.load(Ordering::Acquire));
            w.forget(token);
        }
        assert_eq!(w.len(), 0);
    }

    #[test]
    fn paths_compare_without_case_and_with_either_prefix() {
        assert!(same_path(&wide(r"\\?\usb#vid_1"), &wide(r"\\.\USB#VID_1")));
        assert!(same_path(&wide(r"\??\usb#vid_1"), &wide(r"\\?\usb#vid_1")));
        assert!(!same_path(&wide(r"\\?\usb#vid_1"), &wide(r"\\?\usb#vid_12")));
        assert!(!same_path(&wide(r"\\?\"), &wide(r"\\.\")), "an empty path names nothing");
    }
}
