use midir::{MidiOutput, MidiOutputConnection, MidiOutputPort};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Bindings = BTreeMap<String, String>;

/// Return the selection labels and the opaque native IDs to open for each.
fn assign(saved: &Bindings, found: impl IntoIterator<Item = (Option<String>, String)>) -> Bindings {
    let saved = &trimmed(saved);
    let found: Vec<_> = found.into_iter().collect();
    // Some drivers report the same opaque ID for multiple logical ports. Opening one
    // by that ID could address its sibling, so keep such destinations unavailable.
    let mut seen_ids = BTreeSet::new();
    let ambiguous_ids: BTreeSet<_> = found.iter().filter_map(|(_, id)| (!seen_ids.insert(id)).then_some(id)).collect();
    let raw_names: BTreeSet<_> = found.iter().filter_map(|(name, _)| name.as_deref()).collect();
    let mut known: BTreeMap<_, _> = saved.iter().map(|(label, id)| (id, label)).collect();
    // A device can come back under a new native ID (CoreMIDI gives a re-created port a new
    // unique ID). A port whose name was its own when it was saved follows it, as long as no
    // other port or saved label has that name: then it can only be the same device. Ports that
    // share a name keep strict ID matching, which is what tells two identical interfaces apart.
    for (label, id) in saved {
        // A WinMM binding saved by interface ID alone is still there inside the connector keys of
        // [`winmm_names`]; such a binding is chosen again by hand, not moved.
        let winmm = format!("winmm-port:{}:{id}", id.len());
        if found.iter().any(|(_, listed)| listed == id || listed.starts_with(&winmm)) {
            continue;
        }
        let mut named = found.iter().filter(|(name, _)| name.as_deref() == Some(label.as_str()));
        let (Some((_, new_id)), None) = (named.next(), named.next()) else { continue };
        let others = saved.keys().filter(|other| *other != label && numbered(other, label)).count();
        if others == 0 && !ambiguous_ids.contains(new_id) && !known.contains_key(new_id) {
            known.insert(new_id, label);
        }
    }
    let mut available = Bindings::new();
    for (name, id) in &found {
        let Some(name) = name else { continue };
        if ambiguous_ids.contains(id) {
            continue;
        }
        let label = if let Some(label) = known.get(id) {
            (*label).clone()
        } else if !saved.contains_key(name) && !available.contains_key(name) {
            name.clone()
        } else {
            // A real device can itself be named "DIN (2)". Reserve its literal name.
            let last = saved.len().saturating_add(available.len()).saturating_add(raw_names.len()).saturating_add(2);
            let Some(label) = (2..=last)
                .map(|n| format!("{name} ({n})"))
                .find(|label| !saved.contains_key(label) && !available.contains_key(label) && !raw_names.contains(label.as_str()))
            else {
                continue;
            };
            label
        };
        available.insert(label, id.clone());
    }
    available
}

/// `saved` with each label as the list names ports, without the spaces around it
/// ([`crate::midi::tidy_port_name`]); a label saved with them could never match. A label saved
/// without them wins over the same label saved with them, and a label of spaces only is dropped.
fn trimmed(saved: &Bindings) -> Bindings {
    let mut tidy: Bindings =
        saved.iter().filter(|(label, _)| label.trim() == label.as_str() && !label.is_empty()).map(|(l, id)| (l.clone(), id.clone())).collect();
    for (label, id) in saved {
        let label = label.trim();
        if !label.is_empty() {
            tidy.entry(label.to_owned()).or_insert_with(|| id.clone());
        }
    }
    tidy
}

/// Whether `label` is a numbered label of the port name `name`, such as "DIN (2)" for "DIN".
fn numbered(label: &str, name: &str) -> bool {
    label
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix(" ("))
        .and_then(|rest| rest.strip_suffix(')'))
        .is_some_and(|n| n.parse::<usize>().is_ok_and(|n| n >= 2))
}

type PortNames = Vec<(Option<String>, String)>;

// WinMM gives logical ports on the same USB interface the same opaque ID.
// midir opens an enumerated WinMM object by checking both its name and
// interface ID again. Keep indistinguishable and partially named groups closed.
#[cfg(any(windows, test))]
fn winmm_names(mut ports: PortNames, saved: &Bindings) -> PortNames {
    let mut groups = BTreeMap::new();
    for (name, id) in &ports {
        let group = groups.entry(id.clone()).or_insert((0usize, true));
        group.0 += 1;
        group.1 &= name.is_some();
    }
    for (name, id) in &mut ports {
        let Some(label) = name else { continue };
        let (count, fully_named) = groups[id];
        if !fully_named || id.is_empty() {
            continue;
        }
        // A lone connector is keyed by name too: the interface ID alone would let a sibling
        // that appears later on the same interface inherit its binding. A binding saved by
        // interface ID alone is kept only for a lone connector with the label it was saved under.
        if count == 1 && saved.get(label.as_str()) == Some(id) {
            continue;
        }
        *id = format!("winmm-port:{}:{id}{label}", id.len());
    }
    ports
}

/// The names the output list goes by: the system's, named as the MIDI input list names its own
/// ([`crate::midi::port_base_names`]), so that one ALSA port in both lists has one name (the
/// kernel's `Midi Through:Midi Through Port-0 14:0` is "Midi Through" in both). An ALSA name
/// carries the port's sequencer address (`UM-ONE:UM-ONE MIDI 1 24:0`), which changes when the
/// device comes back as another client (plugged in after another device, or after a restart);
/// without it the device keeps its label, which [`assign`] then moves to the new address as for
/// any port back under a new ID. A CoreMIDI or WinMM name normally has neither part and is left
/// as it is, as in the input list.
fn shown_names(ports: PortNames) -> PortNames {
    fn named(name: &Option<String>) -> Option<&str> {
        name.as_deref().filter(|raw| !raw.trim().is_empty())
    }
    let mut bases = crate::midi::port_base_names(ports.iter().filter_map(|(name, _)| named(name))).into_iter();
    ports.into_iter().map(|(name, id)| (if named(&name).is_some() { bases.next() } else { name }, id)).collect()
}

/// The listed ports (`(system name, port)`) the output list offers: on ALSA (`alsa`) not
/// SoundCraft's own ([`crate::midi::own_alsa_port`]), such as the port an open MIDI input
/// receives on (`SoundCraft:in`), which would send straight back into SoundCraft.
fn offered<P>(ports: Vec<(Option<String>, P)>, alsa: bool) -> Vec<(Option<String>, P)> {
    ports.into_iter().filter(|(name, _)| !(alsa && name.as_deref().is_some_and(crate::midi::own_alsa_port))).collect()
}

fn enumerate(midi: &MidiOutput, saved: &Bindings) -> (Vec<MidiOutputPort>, PortNames) {
    let listed = midi.ports().into_iter().map(|p| (midi.port_name(&p).ok(), p)).collect();
    let (raw, ports): (Vec<_>, Vec<_>) = offered(listed, cfg!(target_os = "linux")).into_iter().map(|(name, p)| ((name, p.id()), p)).unzip();
    let names = shown_names(raw);
    #[cfg(windows)]
    let names = winmm_names(names, saved);
    #[cfg(not(windows))]
    let _ = saved;
    (ports, names)
}

pub(super) fn available(saved: &Bindings) -> Result<Bindings, String> {
    std::panic::catch_unwind(|| {
        let midi = MidiOutput::new(crate::midi::OUTPUT_CLIENT).map_err(|e| e.to_string())?;
        Ok(assign(saved, enumerate(&midi, saved).1))
    })
    .map_err(|_| "MIDI output enumeration failed".to_owned())?
}

/// Lists the output ports with one MIDI client, made when first needed and kept between
/// listings: a client made for every listing is one that other MIDI software sees come and go.
#[derive(Default)]
pub(crate) struct Scanner(Option<MidiOutput>);

impl Scanner {
    pub(crate) fn ids(&mut self, saved: &Bindings) -> Result<Bindings, String> {
        // midir panics on a few failures of the MIDI system; a new client is made next time.
        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if self.0.is_none() {
                self.0 = Some(MidiOutput::new(crate::midi::OUTPUT_CLIENT).map_err(|e| e.to_string())?);
            }
            Ok(self.0.as_ref().map(|midi| enumerate(midi, saved).1).unwrap_or_default())
        }));
        match found {
            Ok(Ok(names)) => Ok(assign(saved, names)),
            Ok(Err(e)) => Err(e),
            Err(_) => {
                self.0 = None;
                Err("MIDI output enumeration failed".to_owned())
            }
        }
    }
}

fn selected<'a>(available: &'a Bindings, label: &str) -> Result<&'a str, String> {
    available.get(label).map(String::as_str).ok_or_else(|| format!("MIDI output {label} unavailable"))
}

/// Open the port bound to `label`. midir panics on a few failures of the MIDI system (see
/// [`Registry::listed`]): that is an error here, so the worker retries a second later.
fn open(label: &str, saved: &Bindings) -> Result<(MidiOutputConnection, String, PortNames), String> {
    std::panic::catch_unwind(|| {
        let midi = MidiOutput::new(crate::midi::OUTPUT_CLIENT).map_err(|e| e.to_string())?;
        let (ports, names) = enumerate(&midi, saved);
        let ids = assign(saved, names.iter().cloned());
        let id = selected(&ids, label)?;
        let index = names.iter().position(|(_, key)| key == id).ok_or_else(|| format!("MIDI output {label} unavailable"))?;
        let conn = midi.connect(&ports[index], crate::midi::OUTPUT_CLIENT).map_err(|e| e.to_string())?;
        Ok((conn, id.to_owned(), names))
    })
    .map_err(|_| format!("MIDI output {label} unavailable"))?
}

/// The worker also pins a legacy selection on its first successful connection, including
/// when the device was unplugged at startup. The UI saves newly learned bindings.
#[derive(Default)]
pub(super) struct Registry {
    ids: std::sync::Mutex<Bindings>,
    /// The native port each label's connection was opened with.
    open_ids: std::sync::Mutex<Bindings>,
    learned: std::sync::atomic::AtomicBool,
}

/// Bind `label` to the native port `id` it was opened on, in `saved`, together with the labels
/// of the other listed ports of the same name ("DIN (2)" beside "DIN"), so that the occurrence
/// labels stay apart after a restart: with A's twin B saved as "DIN (2)", B never takes A's
/// label when A is unplugged (see [`assign`]). A label or port already saved is left as it is.
/// Whether `saved` changed.
fn learn(saved: &mut Bindings, found: &PortNames, label: &str, id: &str) -> bool {
    let mut changed = false;
    if saved.get(label).map(String::as_str) != Some(id) {
        saved.insert(label.to_owned(), id.to_owned());
        changed = true;
    }
    let Some(name) = found.iter().find(|(_, key)| key == id).and_then(|(name, _)| name.clone()) else { return changed };
    let current = assign(saved, found.iter().cloned());
    for (sibling, sibling_id) in current {
        let same_name = found.iter().any(|(n, key)| *key == sibling_id && n.as_deref() == Some(name.as_str()));
        if same_name && sibling != label && !saved.contains_key(&sibling) && !saved.values().any(|v| *v == sibling_id) {
            saved.insert(sibling, sibling_id);
            changed = true;
        }
    }
    changed
}

/// The labels among `labels` that `current` (the assignment of the listed ports) still binds to
/// the native port they were opened with (`opened`).
fn still_bound(current: &Bindings, opened: &Bindings, labels: &BTreeSet<String>) -> BTreeSet<String> {
    labels.iter().filter(|label| current.get(*label).is_some_and(|id| opened.get(*label) == Some(id))).cloned().collect()
}

/// The labels among `labels` that the listed ports `found` still bind to the native port they
/// were opened with (`opened`), and whether `saved` changed.
/// A port of the same name listed beside a label that is still bound is saved beside it now
/// ([`learn`]): one connected after the label opened would otherwise take that label once its
/// port is unplugged.
fn check_listed(saved: &mut Bindings, found: &PortNames, opened: &Bindings, labels: &BTreeSet<String>) -> (BTreeSet<String>, bool) {
    let bound = still_bound(&assign(saved, found.iter().cloned()), opened, labels);
    let mut changed = false;
    for label in &bound {
        if let Some(id) = opened.get(label) {
            changed |= learn(saved, found, label, id);
        }
    }
    (bound, changed)
}

impl Registry {
    pub(super) fn restore(&self, saved: &Bindings) {
        self.ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone_from(saved);
    }

    pub(super) fn opened(&self) -> Option<Bindings> {
        self.learned
            .swap(false, std::sync::atomic::Ordering::Acquire)
            .then(|| self.ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone())
    }

    pub(super) fn connect(&self, label: &str) -> Result<(MidiOutputConnection, Option<String>), String> {
        let saved = self.ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let (connection, id, found) = open(label, &saved)?;
        let mut ids = self.ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if ids.get(label) != saved.get(label) {
            return Err(format!("MIDI output {label} changed while connecting"));
        }
        self.open_ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(label.to_owned(), id.clone());
        // A new binding, or a saved one that followed its device to a new native ID, and the
        // same-name ports beside it.
        if learn(&mut ids, &found, label, &id) {
            self.learned.store(true, std::sync::atomic::Ordering::Release);
        }
        Ok((connection, None))
    }

    /// The labels among `labels` that are still listed and bound to the native port they were
    /// opened with: a label whose saved binding moved to another port is not, so the worker
    /// closes it and opens the port it is bound to now. A port of the same name listed beside
    /// one that is still bound is saved beside it ([`check_listed`]). `None` when the ports
    /// cannot be listed now.
    fn listed(&self, scanner: &mut Option<MidiOutput>, labels: &BTreeSet<String>) -> Option<BTreeSet<String>> {
        let saved = self.ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let found = list_with(scanner, &saved)?;
        let opened = self.open_ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut ids = self.ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (bound, learned) = check_listed(&mut ids, &found, &opened, labels);
        if learned {
            self.learned.store(true, std::sync::atomic::Ordering::Release);
        }
        Some(bound)
    }
}

impl Registry {
    /// Whether a listed port is bound to `label` now, through the kept `scanner`. `None` when the
    /// ports cannot be listed now.
    fn bound_now(&self, scanner: &mut Option<MidiOutput>, label: &str) -> Option<bool> {
        let saved = self.ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let found = list_with(scanner, &saved)?;
        Some(assign(&saved, found).contains_key(label))
    }
}

/// The listed ports, through `scanner`, made when first needed. midir panics on a few failures of
/// the MIDI system; a new scanner is made next time.
fn list_with(scanner: &mut Option<MidiOutput>, saved: &Bindings) -> Option<PortNames> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if scanner.is_none() {
            *scanner = MidiOutput::new(crate::midi::OUTPUT_CLIENT).ok();
        }
        scanner.as_ref().map(|midi| enumerate(midi, saved).1)
    }))
    .unwrap_or_else(|_| {
        *scanner = None;
        None
    })
}

/// How the output worker opens its ports and finds out which of them are still there.
pub(super) trait Connect<C> {
    /// Open `label`, or `None` while it is still being opened elsewhere ([`Opener`]): the worker
    /// asks again shortly.
    fn open(&mut self, label: &str) -> Option<Result<(C, Option<String>), String>>;
    /// Whether [`Connect::listed`] can tell: the worker then wakes once a second to check.
    fn lists(&self) -> bool {
        false
    }
    /// The labels among the connected `labels` that are still listed. `None` when the ports
    /// cannot be listed, which keeps every connection.
    fn listed(&mut self, labels: &BTreeSet<String>) -> Option<BTreeSet<String>> {
        let _ = labels;
        None
    }
    /// Close what was opened for a port the worker no longer `wants` to open. Called once a
    /// turn; returns when to call again while an open is still in progress.
    fn reap(&mut self, now: std::time::Instant, wants: impl Fn(&str) -> bool) -> Option<std::time::Instant> {
        let _ = (now, wants);
        None
    }
    /// Whether a port is being opened elsewhere ([`Opener`]): its handle may be open already.
    fn opening(&self) -> bool {
        false
    }
    /// The worker ends: close what was opened for it, and run `settled` once nothing opened for
    /// it is open any more. Does not wait for an open under way ([`Opener`]): its own thread
    /// closes what it opens, and runs `settled` when it is the last.
    fn end(self, settled: Settled)
    where
        Self: Sized,
    {
        drop(self);
        settled();
    }
}

/// What a worker that ended leaves to be done once nothing opened for it is open ([`Connect::end`]).
pub(super) type Settled = Box<dyn FnOnce() + Send>;

impl<C, F: FnMut(&str) -> Result<(C, Option<String>), String>> Connect<C> for F {
    fn open(&mut self, label: &str) -> Option<Result<(C, Option<String>), String>> {
        Some(self(label))
    }
}

type Opened<C> = Result<(C, Option<String>), String>;

/// Opens ports on threads of their own, one per port being opened. Opening makes a MIDI client
/// and lists the ports, which can keep the MIDI system busy for a while; the worker that times
/// every port's messages only asks, and takes the connection on a later turn. A port that is
/// slow to open holds up neither the worker nor the opening of another port.
pub(super) struct Opener<C> {
    open: std::sync::Arc<dyn Fn(&str) -> Opened<C> + Send + Sync>,
    done: std::sync::mpsc::Sender<(String, Opened<C>)>,
    answers: std::sync::mpsc::Receiver<(String, Opened<C>)>,
    /// Labels being opened.
    asked: BTreeSet<String>,
    /// Answers not yet taken, with when they came. [`Opener::reap`] drops one the worker no
    /// longer asks for (its route went away) on the worker's first turn after it comes, closing
    /// its connection, and any not taken within a second.
    ready: Vec<(String, Opened<C>, std::time::Instant)>,
    /// Shared with the opening threads, for when the worker ends before they do.
    handoff: std::sync::Arc<std::sync::Mutex<Handoff>>,
}

/// The opens under way of an [`Opener`], and what is left to do once they have ended after its
/// worker did ([`Connect::end`]).
#[derive(Default)]
struct Handoff {
    /// Opening threads that have not handed their answer over, or closed it, yet.
    running: usize,
    /// The worker has ended: an opening thread closes what it opened instead of handing it over.
    gone: bool,
    /// Run by the last opening thread to close what it opened, after the worker ended.
    settled: Option<Settled>,
}

fn handoff(h: &std::sync::Mutex<Handoff>) -> std::sync::MutexGuard<'_, Handoff> {
    h.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How often the worker looks for an open still in progress whose port it no longer wants, so
/// that its connection is closed soon after it comes. Above the worker's 100 ms threshold, a
/// worker with no port open waits for it on its message channel instead of sleeping in steps.
const REAP_POLL: std::time::Duration = std::time::Duration::from_millis(150);

impl<C: Send + 'static> Opener<C> {
    pub(super) fn new(open: impl Fn(&str) -> Opened<C> + Send + Sync + 'static) -> Self {
        let (done, answers) = std::sync::mpsc::channel();
        Self { open: std::sync::Arc::new(open), done, answers, asked: BTreeSet::new(), ready: Vec::new(), handoff: std::sync::Arc::default() }
    }

    /// Whether `label` is being opened, or its outcome is waiting to be taken.
    pub(super) fn busy(&self, label: &str) -> bool {
        self.asked.contains(label) || self.ready.iter().any(|(answered, _, _)| answered == label)
    }

    /// The outcome of opening `label`, or `None` while it is being opened.
    pub(super) fn poll(&mut self, label: &str) -> Option<Opened<C>> {
        let now = std::time::Instant::now();
        while let Ok((answered, opened)) = self.answers.try_recv() {
            self.asked.remove(&answered);
            self.ready.push((answered, opened, now));
        }
        if let Some(i) = self.ready.iter().position(|(answered, _, _)| answered == label) {
            return Some(self.ready.swap_remove(i).1);
        }
        if self.asked.contains(label) {
            return None;
        }
        let (open, done, owned, shared) = (self.open.clone(), self.done.clone(), label.to_owned(), self.handoff.clone());
        handoff(&shared).running += 1;
        let spawned = std::thread::Builder::new().name("MIDI output open".into()).spawn({
            let shared = shared.clone();
            move || {
                // A panic is an open that failed: its answer still comes.
                let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| open(&owned)))
                    .unwrap_or_else(|_| Err(format!("MIDI output {owned}: opening it failed")));
                let mut h = handoff(&shared);
                if !h.gone {
                    // Handed over under the lock: the worker, ending, either takes it from its
                    // channel and closes it, or has ended before and it is closed below.
                    h.running -= 1;
                    let _ = done.send((owned, opened));
                    return;
                }
                drop(h);
                // The worker has gone: the connection closes here, then the last thread to close
                // what it opened does what the worker left.
                drop(opened);
                let mut h = handoff(&shared);
                h.running -= 1;
                if h.running == 0
                    && let Some(settled) = h.settled.take()
                {
                    drop(h);
                    settled();
                }
            }
        });
        if let Err(e) = spawned {
            handoff(&shared).running -= 1;
            return Some(Err(format!("MIDI output {label}: {e}")));
        }
        self.asked.insert(label.to_owned());
        None
    }
}

impl<C: Send + 'static> Connect<C> for Opener<C> {
    fn open(&mut self, label: &str) -> Option<Opened<C>> {
        self.poll(label)
    }

    /// Take the answers that came, close those for ports no longer wanted and those not taken
    /// within a second. [`Opener::poll`] runs only for the ports the worker still has, so without
    /// this a connection opened for a route removed meanwhile would stay open, holding a port
    /// that takes one client at a time, until another port was opened.
    fn reap(&mut self, now: std::time::Instant, wants: impl Fn(&str) -> bool) -> Option<std::time::Instant> {
        while let Ok((answered, opened)) = self.answers.try_recv() {
            self.asked.remove(&answered);
            if wants(&answered) {
                self.ready.push((answered, opened, now));
            }
        }
        self.ready.retain(|(answered, _, at)| wants(answered) && now.duration_since(*at) < std::time::Duration::from_secs(1));
        let oldest = self.ready.iter().map(|(_, _, at)| *at + std::time::Duration::from_secs(1)).min();
        let unwanted = self.asked.iter().any(|label| !wants(label)).then_some(now + REAP_POLL);
        oldest.into_iter().chain(unwanted).min()
    }

    fn opening(&self) -> bool {
        !self.asked.is_empty()
    }

    /// What has come is closed now; an open still under way is closed on its own thread when it
    /// ends, and the last of them runs `settled`.
    fn end(self, settled: Settled) {
        let Self { answers, ready, handoff: shared, .. } = self;
        handoff(&shared).gone = true;
        // Nothing is handed over any more: what was is closed here.
        drop(ready);
        while answers.try_recv().is_ok() {}
        drop(answers);
        let mut h = handoff(&shared);
        if h.running == 0 {
            drop(h);
            settled();
        } else {
            h.settled = Some(settled);
        }
    }
}

/// The native ports: opened through the [`Registry`] on the [`Opener`]'s thread, and listed
/// with one scanner kept for the worker's life, as the MIDI inputs are.
pub(super) struct Native {
    registry: std::sync::Arc<Registry>,
    opener: Opener<MidiOutputConnection>,
    scanner: Option<MidiOutput>,
}

impl Native {
    pub(super) fn new(registry: std::sync::Arc<Registry>) -> Self {
        let opening = registry.clone();
        Self { registry, opener: Opener::new(move |label| opening.connect(label)), scanner: None }
    }
}

impl Connect<MidiOutputConnection> for Native {
    fn open(&mut self, label: &str) -> Option<Result<(MidiOutputConnection, Option<String>), String>> {
        // A port that is not listed is not opened: opening makes a MIDI client, and doing that
        // once a second while a device is unplugged loads the MIDI system the open ports send
        // through. The kept scanner tells.
        if !self.opener.busy(label) && self.registry.bound_now(&mut self.scanner, label) == Some(false) {
            return Some(Err(format!("MIDI output {label} unavailable")));
        }
        self.opener.poll(label)
    }

    fn lists(&self) -> bool {
        true
    }

    fn listed(&mut self, labels: &BTreeSet<String>) -> Option<BTreeSet<String>> {
        self.registry.listed(&mut self.scanner, labels)
    }

    fn reap(&mut self, now: std::time::Instant, wants: impl Fn(&str) -> bool) -> Option<std::time::Instant> {
        self.opener.reap(now, wants)
    }

    fn opening(&self) -> bool {
        self.opener.opening()
    }

    fn end(self, settled: Settled) {
        self.opener.end(settled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(ports: &[(&str, &str)]) -> Vec<(Option<String>, String)> {
        ports.iter().map(|(name, id)| (Some(name.to_string()), id.to_string())).collect()
    }

    #[test]
    fn alsa_output_names_lose_the_sequencer_address_so_a_device_back_as_another_client_keeps_its_label() {
        // ALSA lists `Client:Port name client:port` (midir's name), and the port's ID is that
        // address: a USB interface plugged in after another device, or after a restart, comes
        // back as another client. The MIDI inputs show such a port as "UM-ONE MIDI 1"; the
        // output list must too, or the label a track saved stops matching the device.
        let alsa = |client: u8| {
            shown_names(listed(&[
                (&format!("UM-ONE:UM-ONE MIDI 1 {client}:0"), &format!("{client}:0")),
                ("Midi Through:Midi Through Port-0 14:0", "14:0"),
            ]))
        };
        let mut saved = Bindings::new();
        let first = assign(&saved, alsa(20));
        assert_eq!(selected(&first, "UM-ONE MIDI 1"), Ok("20:0"), "{first:?}");
        learn(&mut saved, &alsa(20), "UM-ONE MIDI 1", "20:0");
        let back = assign(&saved, alsa(24));
        assert_eq!(selected(&back, "UM-ONE MIDI 1"), Ok("24:0"), "the label follows the device to its new address: {back:?}");
        // CoreMIDI and WinMM names have no address: they stay as the system gives them.
        for name in ["IAC Driver Bus 1", "MIDIOUT2 (Model 12)", "UM-ONE", "Arturia MiniLab mkII", "DIN (2)"] {
            assert_eq!(shown_names(listed(&[(name, "x")])), listed(&[(name, "x")]));
        }
        assert_eq!(shown_names(vec![(None, "x".into())]), vec![(None, "x".into())]);
    }

    #[test]
    fn an_alsa_port_has_the_same_name_in_the_output_list_as_in_the_input_list() {
        // An ALSA port that both takes and gives MIDI (the kernel's Midi Through, a USB
        // interface's port) is in both lists, under one name: the label a track's output saves
        // and the input name the echo guard compares it with name one device.
        let names = |raw: &[&str]| {
            let found = raw.iter().enumerate().map(|(i, r)| (Some((*r).to_string()), i.to_string())).collect();
            shown_names(found).into_iter().map(|(name, _)| name.unwrap_or_default()).collect::<Vec<_>>()
        };
        for raw in [
            &["Midi Through:Midi Through Port-0 14:0"][..],
            &["Midi Through:Midi Through Port-0 14:0", "UM-ONE:UM-ONE MIDI 1 20:0"],
            &["Midi Through:Midi Through Port-0 14:0", "Midi Through:Midi Through Port-1 14:1"],
        ] {
            assert_eq!(names(raw), crate::midi::unique_names(raw.iter().map(|r| (*r).to_string())), "{raw:?}");
        }
        assert_eq!(names(&["Midi Through:Midi Through Port-0 14:0"]), ["Midi Through"]);
    }

    #[test]
    fn soundcrafts_own_alsa_ports_are_not_offered_as_outputs() {
        // What a Linux machine with only the kernel's Midi Through lists once SoundCraft has
        // opened that input: the connection's own port "SoundCraft:in" is not a destination.
        let found = listed(&[("Midi Through:Midi Through Port-0 14:0", "14:0"), ("SoundCraft:in 128:0", "128:0")]);
        let kept: Vec<_> = offered(found, true).into_iter().map(|(name, _)| name.unwrap_or_default()).collect();
        assert_eq!(kept, ["Midi Through:Midi Through Port-0 14:0"]);
        // CoreMIDI and WinMM lists are kept whole.
        let other = listed(&[("IAC Driver Bus 1", "1"), ("SoundCraft", "2"), ("MIDIOUT2 (Model 12)", "3")]);
        assert_eq!(offered(other.clone(), false), other);
        assert_eq!(offered(other.clone(), true), other);
    }

    #[test]
    fn named_winmm_subports_keep_their_exact_connector_across_reorder_and_partial_disconnect() {
        let raw = listed(&[("DIN", "usb"), ("DAW", "usb"), ("Other", "other")]);
        let names = winmm_names(raw.clone(), &Bindings::new());
        let saved = assign(&Bindings::new(), names);
        assert_ne!(saved["DIN"], saved["DAW"]);
        // A lone connector is keyed by its name as well as its interface.
        assert!(saved["Other"] != "other" && saved["Other"].ends_with("Other"), "{saved:?}");
        let mut reversed = raw;
        reversed.reverse();
        assert_eq!(assign(&saved, winmm_names(reversed, &saved)), saved);
        let single = assign(&saved, winmm_names(listed(&[("DAW", "usb")]), &saved));
        assert_eq!(single.get("DAW"), saved.get("DAW"));
        assert!(!single.contains_key("DIN"));
        let legacy = Bindings::from([("DIN".into(), "usb".into())]);
        let changed = assign(&legacy, winmm_names(listed(&[("DIN", "usb"), ("DAW", "usb")]), &legacy));
        assert!(!changed.contains_key("DIN")); // a legacy ambiguous ID needs reselection
    }

    #[test]
    fn a_lone_winmm_connector_binding_never_passes_to_a_sibling_on_the_same_interface() {
        let learned = assign(&Bindings::new(), winmm_names(listed(&[("DIN", "usb")]), &Bindings::new()));
        let swapped = assign(&learned, winmm_names(listed(&[("DAW", "usb")]), &learned));
        assert!(!swapped.contains_key("DIN"), "{swapped:?}");
        assert_eq!(assign(&learned, winmm_names(listed(&[("DIN", "usb")]), &learned)), learned);
        // A binding saved by interface ID alone follows only the connector it was saved for.
        let legacy = Bindings::from([("DIN".into(), "usb".into())]);
        assert_eq!(assign(&legacy, winmm_names(listed(&[("DIN", "usb")]), &legacy))["DIN"], "usb");
        assert!(!assign(&legacy, winmm_names(listed(&[("DAW", "usb")]), &legacy)).contains_key("DIN"));
    }

    #[test]
    fn ambiguous_winmm_names_and_unreadable_siblings_remain_unavailable() {
        let duplicates = winmm_names(listed(&[("DIN", "usb"), ("DIN", "usb")]), &Bindings::new());
        assert!(assign(&Bindings::new(), duplicates).is_empty());
        let unreadable = vec![(Some("DIN".into()), "usb".into()), (None, "usb".into())];
        assert!(assign(&Bindings::new(), winmm_names(unreadable, &Bindings::new())).is_empty());
    }

    #[test]
    fn review_unnameable_output_with_the_same_id_never_opens_its_named_sibling() {
        let found = [(None, "shared".into()), (Some("DIN".into()), "shared".into()), (Some("Other".into()), "distinct".into())];
        assert_eq!(assign(&Bindings::new(), found), Bindings::from([("Other".into(), "distinct".into())]));
    }

    #[test]
    fn duplicate_calibrations_reserve_literal_names_and_reject_indistinguishable_ids() {
        let found = listed(&[("DIN", "a"), ("DIN", "b"), ("DIN (2)", "c"), ("unstable", "d"), ("unstable", "d")]);
        let available = assign(&Bindings::new(), found);
        assert_eq!(available, Bindings::from([("DIN".into(), "a".into()), ("DIN (2)".into(), "c".into()), ("DIN (3)".into(), "b".into())]));
    }

    #[test]
    fn a_port_back_under_a_new_id_keeps_its_label_when_its_name_is_its_own() {
        let saved = assign(&Bindings::new(), listed(&[("UX Synth", "old"), ("IAC", "iac")]));
        let back = assign(&saved, listed(&[("UX Synth", "new"), ("IAC", "iac")]));
        assert_eq!(back, Bindings::from([("UX Synth".into(), "new".into()), ("IAC".into(), "iac".into())]));
        // Gone again: nothing else takes the label.
        assert_eq!(assign(&saved, listed(&[("IAC", "iac")])), Bindings::from([("IAC".into(), "iac".into())]));
    }

    #[test]
    fn a_port_back_under_a_new_id_is_not_rebound_when_names_repeat() {
        let saved = assign(&Bindings::new(), listed(&[("DIN", "a"), ("DIN", "b")]));
        assert_eq!(saved, Bindings::from([("DIN".into(), "a".into()), ("DIN (2)".into(), "b".into())]));
        // One of two identical interfaces back with a new ID: it could be either.
        let one = assign(&saved, listed(&[("DIN", "c")]));
        assert_eq!(one, Bindings::from([("DIN (3)".into(), "c".into())]));
        // Its twin still there under its saved ID: the newcomer is another device.
        let twin = assign(&saved, listed(&[("DIN", "b"), ("DIN", "c")]));
        assert_eq!(twin, Bindings::from([("DIN (2)".into(), "b".into()), ("DIN (3)".into(), "c".into())]));
        // Two ports of that name listed, neither saved: no guess either.
        let lone = Bindings::from([("Synth".into(), "old".into())]);
        let two = assign(&lone, listed(&[("Synth", "x"), ("Synth", "y")]));
        assert!(!two.values().any(|id| id == "old") && !two.contains_key("Synth"), "{two:?}");
    }

    #[test]
    fn a_rebound_port_is_not_taken_from_a_label_that_still_holds_its_id() {
        // "Synth" saved with an ID that another saved label now owns: strict matching wins.
        let saved = Bindings::from([("Synth".into(), "gone".into()), ("Other".into(), "x".into())]);
        assert_eq!(assign(&saved, listed(&[("Synth", "x")])), Bindings::from([("Other".into(), "x".into())]));
        assert!(numbered("DIN (2)", "DIN") && !numbered("DIN (1)", "DIN") && !numbered("DINO (2)", "DIN") && !numbered("DIN", "DIN"));
    }

    #[test]
    fn a_saved_label_with_spaces_around_it_names_the_port_without_them() {
        // The list names ports without surrounding spaces (`tidy_port_name`), and a track's output
        // is read without them (`MidiOutput::parse`). A binding saved with them (by hand, or under
        // the system's own name with a trailing space) still names the port "UM-ONE".
        for saved_label in [" UM-ONE", "UM-ONE ", "  UM-ONE  "] {
            let saved = Bindings::from([(saved_label.to_owned(), "a".to_owned())]);
            let ids = assign(&saved, listed(&[("UM-ONE", "a")]));
            assert_eq!(selected(&ids, "UM-ONE"), Ok("a"), "{saved_label:?}: {ids:?}");
            assert_eq!(ids.len(), 1, "{saved_label:?}: {ids:?}");
            // Back under a new native ID, it follows by name as a binding without spaces does.
            let back = assign(&saved, listed(&[("UM-ONE", "b")]));
            assert_eq!(selected(&back, "UM-ONE"), Ok("b"), "{saved_label:?}: {back:?}");
        }
        // A binding saved without spaces beside one with them is the one that counts.
        let saved = Bindings::from([("UM-ONE".to_owned(), "a".to_owned()), ("UM-ONE ".to_owned(), "b".to_owned())]);
        let ids = assign(&saved, listed(&[("UM-ONE", "a"), ("UM-ONE", "b")]));
        assert_eq!(selected(&ids, "UM-ONE"), Ok("a"), "{ids:?}");
        // A saved label of spaces only names nothing.
        let saved = Bindings::from([("  ".to_owned(), "a".to_owned())]);
        assert_eq!(assign(&saved, listed(&[("UM-ONE", "a")])).keys().collect::<Vec<_>>(), ["UM-ONE"]);
    }

    #[test]
    fn a_saved_port_unplugged_is_not_replaced_by_its_same_name_sibling_after_a_restart() {
        // Two "DIN" interfaces; a track uses only A. Binding A also saves B's label, so with A
        // unplugged (after a restart, nothing else in memory) B keeps "DIN (2)" and the route on
        // "DIN" stays unavailable instead of playing to B.
        let both = listed(&[("DIN", "a"), ("DIN", "b"), ("IAC", "iac")]);
        let mut saved = Bindings::new();
        assert!(learn(&mut saved, &both, "DIN", "a"));
        assert_eq!(saved, Bindings::from([("DIN".into(), "a".into()), ("DIN (2)".into(), "b".into())]), "IAC is no sibling");
        let restarted: Bindings = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        let after = assign(&restarted, listed(&[("DIN", "b"), ("IAC", "iac")]));
        assert!(selected(&after, "DIN").is_err(), "{after:?}");
        assert_eq!(selected(&after, "DIN (2)").unwrap(), "b");
        // A lone port back under a new ID still follows its label.
        let mut lone = Bindings::new();
        learn(&mut lone, &listed(&[("UX Synth", "old")]), "UX Synth", "old");
        assert_eq!(lone, Bindings::from([("UX Synth".into(), "old".into())]));
        assert_eq!(selected(&assign(&lone, listed(&[("UX Synth", "new")])), "UX Synth").unwrap(), "new");
        // Learning again changes nothing already saved.
        assert!(!learn(&mut saved, &both, "DIN", "a"));
        // Only the twin saved (no room left for "DIN"): B still keeps "DIN (2)", and A, listed
        // again, gets "DIN" by its name.
        let twin_only = Bindings::from([("DIN (2)".into(), "b".into())]);
        let after = assign(&twin_only, listed(&[("DIN", "b"), ("IAC", "iac")]));
        assert!(selected(&after, "DIN").is_err(), "{after:?}");
        assert_eq!(selected(&assign(&twin_only, listed(&[("DIN", "a"), ("DIN", "b")])), "DIN").unwrap(), "a");
        assert_eq!(selected(&assign(&twin_only, listed(&[("DIN", "a")])), "DIN").unwrap(), "a");
    }

    #[test]
    fn a_same_name_port_that_appears_while_a_label_is_open_is_saved_beside_it() {
        // A opened and saved as "DIN" while B was absent; B is connected later, then A unplugged.
        let mut saved = Bindings::from([("DIN".into(), "a".into())]);
        let opened = saved.clone();
        let labels = BTreeSet::from(["DIN".to_owned()]);
        let (bound, learned) = check_listed(&mut saved, &listed(&[("DIN", "a"), ("DIN", "b")]), &opened, &labels);
        assert_eq!(bound, labels);
        assert!(learned);
        assert_eq!(saved, Bindings::from([("DIN".into(), "a".into()), ("DIN (2)".into(), "b".into())]));
        // A gone: B keeps its own label, and "DIN" is unavailable instead of moving to B.
        let (bound, learned) = check_listed(&mut saved, &listed(&[("DIN", "b")]), &opened, &labels);
        assert!(bound.is_empty() && !learned);
        assert!(selected(&assign(&saved, listed(&[("DIN", "b")])), "DIN").is_err());
    }

    #[test]
    fn an_open_label_whose_binding_moved_to_another_port_is_no_longer_listed() {
        let found = || listed(&[("DIN", "a"), ("DIN", "b")]);
        let opened = Bindings::from([("DIN".into(), "a".into())]);
        let labels = BTreeSet::from(["DIN".to_owned()]);
        // Still bound to the port it was opened with.
        assert_eq!(still_bound(&assign(&opened, found()), &opened, &labels), labels);
        // The saved binding now names port b, which is listed: close and reopen on b.
        let moved = Bindings::from([("DIN".into(), "b".into())]);
        assert!(still_bound(&assign(&moved, found()), &opened, &labels).is_empty());
        // Port a unplugged while the label is bound to b: the link to a is not kept either.
        assert!(still_bound(&assign(&moved, listed(&[("DIN", "b")])), &opened, &labels).is_empty());
    }

    #[test]
    fn duplicate_calibrations_follow_the_saved_endpoints_after_reopen_and_unplug() {
        let both = listed(&[("DIN", "device-a"), ("DIN", "device-b")]);
        let saved = assign(&Bindings::new(), both);
        let offsets = BTreeMap::from([("DIN", 701), ("DIN (2)", 302)]);
        let reopened: Bindings = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        let now = assign(&reopened, listed(&[("DIN", "device-b"), ("DIN", "device-a")]));
        let routed: BTreeMap<_, _> = offsets.iter().map(|(label, offset)| (selected(&now, label).unwrap(), *offset)).collect();
        assert_eq!(routed, BTreeMap::from([("device-a", 701), ("device-b", 302)]));
        let now = assign(&reopened, listed(&[("DIN", "device-b")]));
        assert!(selected(&now, "DIN").unwrap_err().contains("unavailable"));
        assert_eq!(selected(&now, "DIN (2)").unwrap(), "device-b");
    }

    /// Reaping wakes the worker only while an open it no longer wants is in progress, closes
    /// what that open brings, and keeps what a wanted open brings for [`Opener::poll`].
    #[test]
    fn reaping_closes_unwanted_opens_and_keeps_wanted_ones() {
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate);
        let (closed_tx, closed) = std::sync::mpsc::channel::<String>();
        struct Link(String, std::sync::mpsc::Sender<String>);
        impl Drop for Link {
            fn drop(&mut self) {
                let _ = self.1.send(self.0.clone());
            }
        }
        let mut opener = Opener::new(move |label: &str| {
            let _ = gate.lock().unwrap().recv();
            Ok((Link(label.to_owned(), closed_tx.clone()), None))
        });
        let now = std::time::Instant::now();
        assert!(opener.reap(now, |_| false).is_none(), "nothing in progress: no wake");
        assert!(opener.poll("A").is_none() && opener.poll("B").is_none(), "both are being opened");
        assert!(opener.reap(now, |_| true).is_none(), "wanted opens are looked for by the worker's own polls");
        assert_eq!(opener.reap(now, |label| label == "B"), Some(now + REAP_POLL), "an unwanted open in progress wakes the worker");
        release.send(()).unwrap();
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while opener.busy("A") && std::time::Instant::now() < deadline {
            opener.reap(std::time::Instant::now(), |label| label == "B");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(closed.recv_timeout(std::time::Duration::from_secs(1)).ok().as_deref(), Some("A"), "A's connection is closed");
        while opener.busy("B") && opener.ready.is_empty() && std::time::Instant::now() < deadline {
            opener.reap(std::time::Instant::now(), |label| label == "B");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let taken = opener.poll("B");
        assert!(matches!(taken, Some(Ok(_))), "B's connection waits for the worker to take it");
        assert!(closed.try_recv().is_err(), "B was not closed");
        drop(taken);
        assert_eq!(closed.try_recv().ok().as_deref(), Some("B"));
    }
}
