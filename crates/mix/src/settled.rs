//! Which stored parameter values a hosted plugin's saved state already holds.
//!
//! A state read from a running plugin holds the parameter values it had been given by then. Giving
//! them to it again after it loads that state is at best useless, and it changes the sound of a
//! plugin that saves one of its settings another way than it takes it. So the session notes, when
//! a state is stored, which of the values stored next to it the plugin had played by then: a flag
//! in [`EditState::flags`](soundcraft_model::EditState::flags) names a hash of the state and one
//! of each such value. An instance made from that state is not sent those values. One that is
//! another now, or that automation drives, is sent as ever, and so is every value stored next to a
//! state nothing is noted about (from an older version, a preset or a script).

use super::instances::INSTRUMENT_SLOT;
use soundcraft_dsp::{ParamInfo, Plugin};
use soundcraft_model::{Insert, Session, Track, TrackId};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};

/// What the flags that note such values start with. The state's hash follows, 16 digits and a dot,
/// and then 8 digits for each value.
pub const SETTLED_FLAG: &str = "plugin.settled.";

/// Values noted for one state before the older ones go: it is the same state again when a value
/// the plugin does not save changes.
const MAX_NOTED: usize = 8192;

/// A value not known to be the plugin's. Stored values are finite.
const UNKNOWN: u32 = f32::NAN.to_bits();

/// A hash that is the same in every version and on every machine, as it is saved with the session.
#[derive(Clone, Copy)]
struct Hash(u64);

impl Hash {
    fn word(&mut self, w: u64) {
        self.0 = (self.0 ^ w).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 ^= self.0 >> 32;
    }

    fn bytes(&mut self, data: &[u8]) {
        self.word(data.len() as u64);
        for chunk in data.chunks(8) {
            let mut w = [0; 8];
            w.iter_mut().zip(chunk).for_each(|(w, b)| *w = *b);
            self.word(u64::from_le_bytes(w));
        }
    }

    /// Of a value stored next to the state this is the hash of.
    fn value(mut self, key: &str, value: f32) -> u32 {
        self.bytes(key.as_bytes());
        self.word(u64::from(value.to_bits()));
        (self.0 >> 32) as u32
    }

    fn flag(self) -> String {
        format!("{SETTLED_FLAG}{:016x}.", self.0)
    }
}

/// The values a live instance has, shared by the audio thread that gives them to it and the control
/// thread that reads its state.
#[derive(Debug, Default)]
pub struct LiveValues {
    /// The stored values that were in the state the instance was made from.
    pub(crate) in_state: Vec<(String, f32)>,
    params: &'static [ParamInfo],
    /// The bits of the stored value each of `params` last played with, or [`UNKNOWN`]: it was not
    /// given one, has yet to play with the one it was given, or automation drives it.
    played: Box<[AtomicU32]>,
    /// The plugin's own value of each parameter that reports one: what it had when it was made,
    /// before anything was sent to it. For those in `own_before`, what an instance before it had.
    own: HashMap<&'static str, f32>,
    /// The parameters whose own value this instance can't tell: the state it was made from can hold the stored value
    /// or a lane's already.
    pub(crate) own_before: Vec<(&'static str, f32)>,
}

impl LiveValues {
    /// For an instance with these parameters, made from a state that holds the values `in_state`.
    pub(crate) fn new(params: &'static [ParamInfo], in_state: Vec<(String, f32)>) -> Self {
        let played = params.iter().map(|_| AtomicU32::new(UNKNOWN)).collect();
        let values = LiveValues { played, params, in_state, ..Default::default() };
        for (k, v) in &values.in_state {
            if let Some(i) = params.iter().position(|p| p.id == k) {
                values.note(i, Some(*v));
            }
        }
        values
    }

    pub(crate) fn note(&self, param: usize, value: Option<f32>) {
        if let Some(p) = self.played.get(param) {
            p.store(value.map_or(UNKNOWN, f32::to_bits), Ordering::Release);
        }
    }

    /// Notes the own values of `plugin`, just made in place of the instance `before` is of. Its state can hold
    /// another value for each parameter that is `given` one, stored or by a lane.
    pub(crate) fn note_own(&mut self, plugin: &dyn Plugin, given: impl Fn(&str) -> bool, before: Option<&LiveValues>) {
        let finite = |v: &f32| v.is_finite();
        self.own = self.params.iter().filter_map(|p| Some((p.id, plugin.param(p.id).filter(finite)?))).collect();
        if let Some(before) = before {
            // Those read with the state are newer.
            let unknown = self.params.iter().filter(|p| given(p.id) && self.own_before(p.id).is_none());
            let had: Vec<_> = unknown.filter_map(|p| Some((p.id, *before.own.get(p.id)?))).collect();
            self.own_before.extend(had);
        }
        self.own.extend(self.own_before.iter().copied());
    }

    /// Takes the plugin's own values that were read with the state the instance was made from.
    pub(crate) fn take_own<'a>(&mut self, own: impl Fn(&str) -> Option<&'a f32>) {
        self.own_before = self.params.iter().filter_map(|p| Some((p.id, *own(p.id).filter(|v| v.is_finite())?))).collect();
    }

    /// The plugin's own value of `id`, where the state the instance was made from can hold another.
    pub fn own_before(&self, id: &str) -> Option<f32> {
        self.own_before.iter().find(|(own, _)| *own == id).map(|(_, v)| *v)
    }

    pub(crate) fn own(&self, id: &str) -> Option<f32> {
        self.own.get(id).copied()
    }

    /// The stored values the instance has played with. Ask before reading its state: the state
    /// then holds at least those.
    pub fn played(&self) -> Vec<(&'static str, f32)> {
        let value = |p: &AtomicU32| Some(f32::from_bits(p.load(Ordering::Acquire))).filter(|v| v.is_finite());
        self.params.iter().zip(&self.played).filter_map(|(i, p)| Some((i.id, value(p)?))).collect()
    }
}

pub(crate) fn insert(t: &Track, slot: usize) -> Option<&Insert> {
    if slot == INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() }
}

/// `None` without a state.
fn state_hash(ins: &Insert) -> Option<Hash> {
    let mut h = Hash(0xcbf2_9ce4_8422_2325);
    h.bytes(ins.plugin.as_bytes());
    h.bytes(ins.state.as_ref()?.as_bytes());
    Some(h)
}

/// The flags that start with `prefix`.
fn flags<'a>(s: &'a Session, prefix: &'a str) -> impl Iterator<Item = &'a String> {
    s.edit.flags.range(prefix.to_string()..).take_while(move |f| f.starts_with(prefix))
}

/// What is noted about the state `of` is the hash of.
fn noted(s: &Session, of: Hash) -> BTreeSet<u32> {
    let prefix = of.flag();
    let hashes = |f: &String| {
        let digits = f.get(prefix.len()..).unwrap_or_default().as_bytes();
        digits.chunks(8).filter_map(|c| u32::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect::<Vec<_>>()
    };
    flags(s, &prefix).flat_map(hashes).collect()
}

/// The flags about the states of the plugins on `track`: what goes along when a copy of it leaves this session.
pub fn settled_flags(s: &Session, track: TrackId) -> Vec<String> {
    let plugins = s.track(track).into_iter().flat_map(|t| t.mixer.inserts.iter().flatten().chain(&t.instrument));
    plugins.filter_map(state_hash).flat_map(|of| flags(s, &of.flag()).cloned().collect::<Vec<_>>()).collect()
}

/// The values stored for the plugin in this slot that the state stored there holds.
pub fn settled_values(s: &Session, track: TrackId, slot: usize) -> Vec<(String, f32)> {
    let Some(ins) = s.track(track).and_then(|t| insert(t, slot)) else { return Vec::new() };
    let Some(state) = state_hash(ins) else { return Vec::new() };
    let noted = noted(s, state);
    ins.params.iter().filter(|(k, v)| noted.contains(&state.value(k, **v))).map(|(k, v)| (k.clone(), *v)).collect()
}

/// The flag that notes that the state in this slot holds the values the plugin had `played` with
/// when it was read, those that are still the ones stored. `None` when there is nothing to add.
pub fn settled_flag(s: &Session, track: TrackId, slot: usize, played: impl Fn(&str) -> Option<f32>) -> Option<String> {
    let ins = s.track(track).and_then(|t| insert(t, slot))?;
    let state = state_hash(ins)?;
    let holds = ins.params.iter().filter(|(k, v)| played(k).is_some_and(|p| p.to_bits() == v.to_bits()));
    let mut now: BTreeSet<u32> = holds.map(|(k, v)| state.value(k, *v)).collect();
    let before = noted(s, state);
    if now.is_subset(&before) {
        return None;
    }
    if before.len() < MAX_NOTED {
        now.extend(before);
    }
    Some(now.iter().fold(state.flag(), |f, h| f + &format!("{h:08x}")))
}

/// Sets a [`settled_flag`] in place of the one it adds to. Flags of states the session no longer
/// has are cleared once there are many: finding them reads every state.
pub fn note_settled(s: &mut Session, flag: &str) {
    let state = |f: &str| f.get(..SETTLED_FLAG.len() + 17).unwrap_or_default().to_string();
    let same = state(flag);
    s.edit.flags.retain(|f| !f.starts_with(&same));
    s.edit.set_flag(flag, true);
    let plugins = || s.tracks.iter().flat_map(|t| t.mixer.inserts.iter().flatten().chain(&t.instrument)).filter(|i| i.state.is_some());
    if flags(s, SETTLED_FLAG).count() > 2 * plugins().count() + 32 {
        let kept: BTreeSet<String> = plugins().filter_map(state_hash).map(Hash::flag).collect();
        s.edit.flags.retain(|f| !f.starts_with(SETTLED_FLAG) || kept.contains(&state(f)));
    }
}
