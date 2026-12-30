use std::sync::atomic::{AtomicU64, Ordering};

use super::{
    CLAP_BEATTIME_FACTOR, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_GESTURE_BEGIN,
    CLAP_EVENT_PARAM_GESTURE_END, CLAP_EVENT_PARAM_VALUE, CLAP_EVENT_TRANSPORT, CLAP_SECTIME_FACTOR, CLAP_TRANSPORT_HAS_BEATS_TIMELINE,
    CLAP_TRANSPORT_HAS_SECONDS_TIMELINE, CLAP_TRANSPORT_HAS_TEMPO, CLAP_TRANSPORT_HAS_TIME_SIGNATURE, CLAP_TRANSPORT_IS_PLAYING,
    CLAP_TRANSPORT_IS_RECORDING, MAX_STATE_BYTES, Transport, c_void, clap_event_header, clap_event_midi, clap_event_note, clap_event_param_gesture,
    clap_event_param_value, clap_event_transport, clap_input_events, clap_istream, clap_ostream, clap_output_events,
};

// ---- events --------------------------------------------------------------------------------

/// What a plugin reported about one of its parameters (plugin → host), in the order it did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Report {
    Value(u32, f64),
    /// Someone took hold of the parameter's control in the plugin's GUI. With the value the host had
    /// given it by then, if it gave it one since the last look (see [`HostSet`]).
    Begin(u32, Option<f64>),
    /// They let it go.
    End(u32),
}

/// The value the host last gave each parameter (by id; as `f64` bits, NaN for none) since the editor
/// last looked or a gesture on it began: set on the audio thread, and taken there for a gesture the
/// plugin reports, so a value given after the grab doesn't count as the one from before it.
#[derive(Default)]
pub(crate) struct HostSet(Box<[(u32, AtomicU64)]>);

impl HostSet {
    pub fn new(ids: &[u32]) -> HostSet {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        HostSet(ids.into_iter().map(|id| (id, AtomicU64::new(f64::NAN.to_bits()))).collect())
    }

    fn get(&self, id: u32) -> Option<&AtomicU64> {
        let i = self.0.binary_search_by_key(&id, |v| v.0).ok()?;
        self.0.get(i).map(|v| &v.1)
    }

    pub fn put(&self, id: u32, value: f64) {
        if let Some(v) = self.get(id) {
            v.store(value.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn take(&self, id: u32) -> Option<f64> {
        let v = f64::from_bits(self.get(id)?.swap(f64::NAN.to_bits(), Ordering::Relaxed));
        v.is_finite().then_some(v)
    }

    /// `report` as the plugin makes it: a begin gets the value its parameter had from the host, unless
    /// the plugin has reported one of its own since.
    fn note(&self, report: Report) -> Report {
        match report {
            Report::Begin(id, _) => Report::Begin(id, self.take(id)),
            Report::Value(id, _) => {
                self.take(id);
                report
            }
            Report::End(_) => report,
        }
    }
}

/// Where a plugin's reports go while it processes.
pub(super) struct ReportSink<'a> {
    pub(super) queue: &'a mut Vec<Report>,
    pub(super) host_set: &'a HostSet,
}

/// Room values leave in a queue of reports, so a begin or end still fits: a lost end would leave
/// the control held.
const GESTURE_ROOM: usize = 64;

/// Queues a report, never growing the queue. False when there was no room for it. An end in a queue
/// full of begins and ends (a large preset) takes the place of a begin whose end is queued too.
pub(super) fn queue_report(queue: &mut Vec<Report>, report: Report) -> bool {
    let room = if matches!(report, Report::Value(..)) { GESTURE_ROOM } else { 0 };
    if matches!(report, Report::End(_)) && queue.len() >= queue.capacity() {
        let ended = |&(i, r): &(usize, &Report)| matches!(*r, Report::Begin(id, _) if queue.iter().skip(i).any(|e| *e == Report::End(id)));
        // Bounded, as this runs on the audio thread: the first of them have ended if any has.
        let begins = queue.iter().enumerate().filter(|(_, r)| matches!(r, Report::Begin(..))).take(GESTURE_ROOM);
        if let Some((i, _)) = begins.into_iter().find(ended) {
            queue.remove(i);
        }
    }
    let fits = queue.len().saturating_add(room) < queue.capacity();
    if fits {
        queue.push(report);
    }
    fits
}

/// Queues a report as it comes from the plugin. Unlike in [`hand_over`] an end can't wait here: without room, it
/// takes the place of the first begin. A control not known to be held is better than one held for good.
fn take_report(queue: &mut Vec<Report>, report: Report) {
    if !queue_report(queue, report)
        && matches!(report, Report::End(_))
        && let Some(i) = queue.iter().position(|r| matches!(r, Report::Begin(..)))
    {
        queue.remove(i);
        queue.push(report);
    }
}

/// Moves the reports to the queue the UI reads. Values that don't fit are dropped. Begins and ends wait
/// for the next block, with all that came after them: an end before its begin would leave it held.
pub(super) fn hand_over(reports: &mut Vec<Report>, queue: &mut Vec<Report>) {
    let mut wait = false;
    reports.retain(|&r| {
        if matches!(r, Report::Value(..)) {
            queue_report(queue, r);
            return false;
        }
        wait = wait || !queue_report(queue, r);
        wait
    });
}

/// A host → plugin event, safe to build anywhere; converted to CLAP structs inside `process`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Event {
    Param {
        time: u32,
        id: u32,
        value: f64,
    },
    NoteOn {
        time: u32,
        channel: u8,
        key: u8,
        velocity: f64,
    },
    NoteOff {
        time: u32,
        channel: u8,
        key: u8,
    },
    /// A raw MIDI 1.0 message (for plugins whose note port speaks only MIDI).
    Midi {
        time: u32,
        data: [u8; 3],
    },
}

impl Event {
    pub fn time(&self) -> u32 {
        match *self {
            Event::Param { time, .. } | Event::NoteOn { time, .. } | Event::NoteOff { time, .. } | Event::Midi { time, .. } => time,
        }
    }
    pub fn set_time(&mut self, t: u32) {
        match self {
            Event::Param { time, .. } | Event::NoteOn { time, .. } | Event::NoteOff { time, .. } | Event::Midi { time, .. } => *time = t,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum RawEvent {
    Note(clap_event_note),
    Param(clap_event_param_value),
    Midi(clap_event_midi),
}

impl RawEvent {
    fn header(&self) -> *const clap_event_header {
        // The header is the first field of every `repr(C)` CLAP event struct, so a pointer to it is
        // a pointer to the whole event, as CLAP expects.
        match self {
            RawEvent::Note(e) => &e.header,
            RawEvent::Param(e) => &e.header,
            RawEvent::Midi(e) => &e.header,
        }
    }

    pub(super) fn from_event(e: &Event, offset: u32) -> RawEvent {
        let header = |size: usize, type_: u16, time: u32| clap_event_header {
            size: u32::try_from(size).unwrap_or(u32::MAX),
            time: time.saturating_sub(offset),
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_,
            flags: 0,
        };
        match *e {
            Event::Param { time, id, value } => RawEvent::Param(clap_event_param_value {
                header: header(size_of::<clap_event_param_value>(), CLAP_EVENT_PARAM_VALUE, time),
                param_id: id,
                cookie: std::ptr::null_mut(),
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value,
            }),
            Event::NoteOn { time, channel, key, velocity } => RawEvent::Note(clap_event_note {
                header: header(size_of::<clap_event_note>(), CLAP_EVENT_NOTE_ON, time),
                note_id: -1,
                port_index: 0,
                channel: i16::from(channel),
                key: i16::from(key),
                velocity,
            }),
            Event::NoteOff { time, channel, key } => RawEvent::Note(clap_event_note {
                header: header(size_of::<clap_event_note>(), CLAP_EVENT_NOTE_OFF, time),
                note_id: -1,
                port_index: 0,
                channel: i16::from(channel),
                key: i16::from(key),
                velocity: 0.0,
            }),
            Event::Midi { time, data } => {
                RawEvent::Midi(clap_event_midi { header: header(size_of::<clap_event_midi>(), CLAP_EVENT_MIDI, time), port_index: 0, data })
            }
        }
    }
}

pub(super) fn transport_event(t: &Transport) -> clap_event_transport {
    let fixed = |x: f64, factor: i64| if x.is_finite() { (x * factor as f64).round() as i64 } else { 0 };
    let mut flags =
        CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
    if t.playing {
        flags |= CLAP_TRANSPORT_IS_PLAYING;
    }
    if t.recording {
        flags |= CLAP_TRANSPORT_IS_RECORDING;
    }
    clap_event_transport {
        header: clap_event_header {
            size: u32::try_from(size_of::<clap_event_transport>()).unwrap_or(u32::MAX),
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_TRANSPORT,
            flags: 0,
        },
        flags,
        song_pos_beats: fixed(t.quarters, CLAP_BEATTIME_FACTOR),
        song_pos_seconds: fixed(t.seconds, CLAP_SECTIME_FACTOR),
        tempo: t.tempo,
        tempo_inc: 0.0,
        loop_start_beats: 0,
        loop_end_beats: 0,
        loop_start_seconds: 0,
        loop_end_seconds: 0,
        bar_start: fixed(t.bar_start, CLAP_BEATTIME_FACTOR),
        bar_number: i32::try_from(t.bar).unwrap_or(0),
        tsig_num: u16::try_from(t.numerator).unwrap_or(4),
        tsig_denom: u16::try_from(t.denominator).unwrap_or(4),
    }
}

pub(super) unsafe extern "C" fn in_events_size(list: *const clap_input_events) -> u32 {
    if list.is_null() {
        return 0;
    }
    // SAFETY: `list` is the `clap_input_events` we built in `process`; its ctx is the event Vec.
    let v = unsafe { ((*list).ctx as *const Vec<RawEvent>).as_ref() };
    v.map_or(0, |v| u32::try_from(v.len()).unwrap_or(u32::MAX))
}

pub(super) unsafe extern "C" fn in_events_get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
    if list.is_null() {
        return std::ptr::null();
    }
    // SAFETY: as in `in_events_size`; the Vec is not mutated while the plugin processes.
    let v = unsafe { ((*list).ctx as *const Vec<RawEvent>).as_ref() };
    v.and_then(|v| v.get(index as usize)).map_or(std::ptr::null(), RawEvent::header)
}

pub(super) unsafe extern "C" fn out_events_try_push(list: *const clap_output_events, event: *const clap_event_header) -> bool {
    // Plugin → host events are accepted. Parameter values (typically edits in the plugin's GUI)
    // and the gestures around them are kept, while there is room, so the UI can write them into
    // the session; the rest is ignored.
    if list.is_null() || event.is_null() {
        return true;
    }
    // SAFETY: CLAP passes a valid event header for the duration of the call.
    let h = unsafe { &*event };
    if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
        return true;
    }
    let report = match h.type_ {
        CLAP_EVENT_PARAM_VALUE if h.size as usize >= size_of::<clap_event_param_value>() => {
            // SAFETY: the header says this is a complete `clap_event_param_value` (type and size checked).
            let e = unsafe { &*event.cast::<clap_event_param_value>() };
            if !e.value.is_finite() {
                return true;
            }
            Report::Value(e.param_id, e.value)
        }
        CLAP_EVENT_PARAM_GESTURE_BEGIN | CLAP_EVENT_PARAM_GESTURE_END if h.size as usize >= size_of::<clap_event_param_gesture>() => {
            // SAFETY: the header says this is a complete `clap_event_param_gesture` (type and size checked).
            let id = unsafe { &*event.cast::<clap_event_param_gesture>() }.param_id;
            if h.type_ == CLAP_EVENT_PARAM_GESTURE_BEGIN { Report::Begin(id, None) } else { Report::End(id) }
        }
        _ => return true,
    };
    // SAFETY: `ctx` is null or the `ReportSink` on `process`'s stack frame, alive and borrowed by
    // nobody else for the duration of the plugin call.
    if let Some(sink) = unsafe { ((*list).ctx as *mut ReportSink<'_>).as_mut() } {
        take_report(sink.queue, sink.host_set.note(report));
    }
    true
}

// ---- state streams -------------------------------------------------------------------------

/// Read side of an in-memory state blob.
pub(super) struct ReadCursor<'a> {
    pub(super) data: &'a [u8],
    pub(super) pos: usize,
}

pub(super) unsafe extern "C" fn istream_read(stream: *const clap_istream, buffer: *mut c_void, size: u64) -> i64 {
    if stream.is_null() || buffer.is_null() {
        return -1;
    }
    // SAFETY: `ctx` is the `ReadCursor` on `load_state`'s stack frame, alive during the call.
    let Some(c) = (unsafe { ((*stream).ctx as *mut ReadCursor<'_>).as_mut() }) else { return -1 };
    let rest = c.data.get(c.pos..).unwrap_or(&[]);
    let n = rest.len().min(usize::try_from(size).unwrap_or(usize::MAX));
    if let Some(src) = rest.get(..n) {
        // SAFETY: the plugin provides `size` ≥ `n` writable bytes at `buffer`; `src` is `n`
        // readable bytes of our own slice; they cannot overlap.
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), buffer.cast::<u8>(), n) };
    }
    c.pos += n;
    i64::try_from(n).unwrap_or(-1)
}

pub(super) unsafe extern "C" fn ostream_write(stream: *const clap_ostream, buffer: *const c_void, size: u64) -> i64 {
    if stream.is_null() || buffer.is_null() {
        return -1;
    }
    // SAFETY: `ctx` is the output Vec on `save_state`'s stack frame, alive during the call.
    let Some(v) = (unsafe { ((*stream).ctx as *mut Vec<u8>).as_mut() }) else { return -1 };
    let Ok(n) = usize::try_from(size) else { return -1 };
    if v.len().saturating_add(n) > MAX_STATE_BYTES {
        return -1;
    }
    // SAFETY: the plugin provides `size` readable bytes at `buffer` for the call.
    let src = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), n) };
    v.extend_from_slice(src);
    i64::try_from(n).unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::{HostSet, Report, hand_over, queue_report, take_report};

    #[test]
    fn a_begin_has_the_hosts_value_unless_the_plugin_gave_one_since() {
        let host = HostSet::new(&[1, 2]);
        host.put(1, 0.25);
        host.put(2, 0.25);
        host.note(Report::Value(2, 0.75));
        assert_eq!(host.note(Report::Begin(1, None)), Report::Begin(1, Some(0.25)));
        assert_eq!(host.note(Report::Begin(2, None)), Report::Begin(2, None));
    }

    #[test]
    fn an_end_always_finds_room_among_the_gestures_of_a_large_preset() {
        let mut queue = Vec::with_capacity(100);
        let mut id = 0;
        while queue.len() < queue.capacity() {
            id += 1;
            queue_report(&mut queue, Report::Begin(id, None));
            queue_report(&mut queue, Report::End(id));
        }
        let full = queue.capacity();
        assert!(!queue_report(&mut queue, Report::Begin(1_000, None)), "a begin waits");
        assert!(queue_report(&mut queue, Report::End(1_001)), "held since before the preset");
        assert_eq!((queue.len(), queue.capacity()), (full, full));
        assert_eq!(queue.last(), Some(&Report::End(1_001)));
        assert!((1..=id).all(|id| queue.contains(&Report::End(id))));
    }

    #[test]
    fn an_end_finds_room_among_controls_that_are_all_still_held() {
        let mut queue = Vec::with_capacity(100);
        for id in 0..200 {
            take_report(&mut queue, Report::Begin(id, None));
        }
        let full = queue.capacity();
        take_report(&mut queue, Report::End(1_001));
        assert_eq!((queue.len(), queue.capacity(), queue.last()), (full, full, Some(&Report::End(1_001))));
    }

    #[test]
    fn a_begin_that_waits_for_room_is_not_overtaken_by_its_end() {
        let (mut reports, mut queue) = (Vec::with_capacity(1_000), Vec::with_capacity(200));
        for id in 0..150 {
            reports.extend([Report::Begin(id, None), Report::Value(id, 0.5), Report::End(id)]);
        }
        let mut seen = Vec::new();
        for _ in 0..5 {
            hand_over(&mut reports, &mut queue);
            seen.append(&mut queue);
        }
        assert!(reports.is_empty());
        for id in 0..150 {
            let last = seen.iter().rfind(|r| matches!(r, Report::Begin(i, _) | Report::End(i) if *i == id));
            assert_eq!(last, Some(&Report::End(id)));
        }
    }
}
