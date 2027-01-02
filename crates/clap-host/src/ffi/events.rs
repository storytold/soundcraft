use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::{
    CLAP_BEATTIME_FACTOR, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_DONT_RECORD, CLAP_EVENT_MIDI, CLAP_EVENT_MIDI_SYSEX, CLAP_EVENT_NOTE_OFF,
    CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END, CLAP_EVENT_PARAM_VALUE, CLAP_EVENT_TRANSPORT,
    CLAP_SECTIME_FACTOR, CLAP_TRANSPORT_HAS_BEATS_TIMELINE, CLAP_TRANSPORT_HAS_SECONDS_TIMELINE, CLAP_TRANSPORT_HAS_TEMPO,
    CLAP_TRANSPORT_HAS_TIME_SIGNATURE, CLAP_TRANSPORT_IS_PLAYING, CLAP_TRANSPORT_IS_RECORDING, MAX_STATE_BYTES, Transport, c_void, clap_event_header,
    clap_event_midi, clap_event_midi_sysex, clap_event_note, clap_event_param_gesture, clap_event_param_value, clap_event_transport,
    clap_input_events, clap_istream, clap_ostream, clap_output_events,
};

use soundcraft_dsp::{SysExQueue, SysExSpan};

// ---- events --------------------------------------------------------------------------------

/// What a plugin reported about one of its parameters (plugin → host), in the order it did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Report {
    Value(u32, f64),
    /// A value the plugin marked `CLAP_EVENT_DONT_RECORD`: the session follows it like any other, but no
    /// gesture records it.
    Unrecorded(u32, f64),
    /// Someone took hold of the parameter's control in the plugin's GUI. With the value the host had
    /// given it by then, if it gave it one since the last look (see [`HostSet`]).
    Begin(u32, Option<f64>),
    /// A grab that is not to be recorded: the plugin marked it `CLAP_EVENT_DONT_RECORD`, or made it while its
    /// window was still opening (see [`Opening`]). Decided when the plugin reported it, and kept until its [`Report::End`].
    Aside(u32),
    /// They let it go.
    End(u32),
}

impl Report {
    /// A report of a parameter's value, which the session follows.
    fn is_value(&self) -> bool {
        matches!(self, Report::Value(..) | Report::Unrecorded(..))
    }
}

/// Whether the editor's window is opening, for the audio thread to read: a grab the plugin reports in that time is not a
/// hand. Decided there, when the plugin reports it, not when the UI reads the report, which can be much later.
#[derive(Default)]
pub(crate) struct Opening(AtomicU64);

/// Nanoseconds since the first call, on a clock the audio thread can read.
fn clock_ns() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(START.get_or_init(Instant::now).elapsed().as_nanos()).map_or(u64::MAX - 1, |ns| ns.min(u64::MAX - 1))
}

impl Opening {
    /// No end is known: the window is being made.
    pub fn begin(&self) {
        self.0.store(u64::MAX, Ordering::Relaxed);
    }

    /// The window is made; what the plugin reports for `window` more is still part of opening it.
    pub fn end_in(&self, window: Duration) {
        let until = clock_ns().saturating_add(u64::try_from(window.as_nanos()).unwrap_or(u64::MAX));
        self.0.store(until.min(u64::MAX - 1), Ordering::Relaxed);
    }

    /// Whether it is opening now. Never blocks or allocates.
    fn covers_now(&self) -> bool {
        let until = self.0.load(Ordering::Relaxed);
        until == u64::MAX || clock_ns() < until
    }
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
            Report::Value(id, _) | Report::Unrecorded(id, _) => {
                self.take(id);
                report
            }
            Report::Aside(_) | Report::End(_) => report,
        }
    }
}

/// Where a plugin's reports go while it processes.
pub(super) struct ReportSink<'a> {
    pub(super) queue: &'a mut Vec<Report>,
    pub(super) host_set: &'a HostSet,
    pub(super) opening: &'a Opening,
}

/// Most parameter values a queue of reports holds, whatever gestures are queued among them: a large preset reports
/// each of its parameters' values with a begin and an end around it.
pub(super) const VALUE_CAP: usize = 256;

/// Most begins, asides and ends a queue of reports holds, whatever values are queued among them: room for both ends of
/// a gesture on every parameter that can have a value queued. A lost end would leave the control held.
pub(super) const GESTURE_CAP: usize = 2 * VALUE_CAP;

/// How many begins are looked through for one whose end is queued too.
const BEGINS_SEARCHED: usize = 64;

/// Whether a value (or else a begin, aside or end) fits in the queue without growing it, and without taking
/// the room of the other kind.
fn has_room(queue: &[Report], value: bool, capacity: usize) -> bool {
    let cap = if value { VALUE_CAP } else { GESTURE_CAP };
    if queue.len() >= capacity {
        return false;
    }
    // Fewer entries than the limit fit whatever they are. Only a fuller queue is counted: at most `VALUE_CAP +
    // GESTURE_CAP` entries, so this is bounded on the audio thread.
    if queue.len() < cap {
        return true;
    }
    let values = queue.iter().filter(|r| r.is_value()).count();
    if value { values < VALUE_CAP } else { queue.len() - values < GESTURE_CAP }
}

/// Queues a report, never growing the queue. False when there was no room for it. Values and gestures have room of
/// their own ([`VALUE_CAP`], [`GESTURE_CAP`]). An end in a queue full of begins and ends (a large preset) takes the
/// place of a begin whose end is queued too.
pub(super) fn queue_report(queue: &mut Vec<Report>, report: Report) -> bool {
    let value = report.is_value();
    if matches!(report, Report::End(_)) && !has_room(queue, false, queue.capacity()) {
        let ended = |&(i, r): &(usize, &Report)| matches!(*r, Report::Begin(id, _) if queue.iter().skip(i).any(|e| *e == Report::End(id)));
        // Bounded, as this runs on the audio thread: the first of them have ended if any has.
        let begins = queue.iter().enumerate().filter(|(_, r)| matches!(r, Report::Begin(..))).take(BEGINS_SEARCHED);
        if let Some((i, _)) = begins.into_iter().find(ended) {
            queue.remove(i);
        }
    }
    let fits = has_room(queue, value, queue.capacity());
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
        && let Some(i) = queue.iter().position(|r| matches!(r, Report::Begin(..) | Report::Aside(_)))
    {
        queue.remove(i);
        queue.push(report);
    }
}

/// Moves the reports to the queue the UI reads, in the order they came. Values that don't fit are dropped. Begins
/// and ends wait for the next block, with all that came after them: an end before its begin would leave it held, and
/// a value before it would not be in the gesture.
pub(super) fn hand_over(reports: &mut Vec<Report>, queue: &mut Vec<Report>) {
    let mut wait = false;
    reports.retain(|&r| {
        if wait {
            return true;
        }
        if r.is_value() {
            queue_report(queue, r);
            return false;
        }
        wait = !queue_report(queue, r);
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
    SysEx {
        time: u32,
        message: SysExSpan,
    },
}

impl Event {
    pub fn time(&self) -> u32 {
        match *self {
            Event::Param { time, .. }
            | Event::NoteOn { time, .. }
            | Event::NoteOff { time, .. }
            | Event::Midi { time, .. }
            | Event::SysEx { time, .. } => time,
        }
    }
    pub fn set_time(&mut self, t: u32) {
        match self {
            Event::Param { time, .. }
            | Event::NoteOn { time, .. }
            | Event::NoteOff { time, .. }
            | Event::Midi { time, .. }
            | Event::SysEx { time, .. } => *time = t,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum RawEvent {
    Note(clap_event_note),
    Param(clap_event_param_value),
    Midi(clap_event_midi),
    /// Its bytes are the [`SysExQueue`]'s.
    SysEx(clap_event_midi_sysex),
}

impl RawEvent {
    fn header(&self) -> *const clap_event_header {
        // The header is the first field of every `repr(C)` CLAP event struct, so a pointer to it is
        // a pointer to the whole event, as CLAP expects.
        match self {
            RawEvent::Note(e) => &e.header,
            RawEvent::Param(e) => &e.header,
            RawEvent::Midi(e) => &e.header,
            RawEvent::SysEx(e) => &e.header,
        }
    }

    pub(super) fn from_event(e: &Event, sysex: &SysExQueue, offset: u32) -> RawEvent {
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
            Event::SysEx { time, message } => {
                let bytes = sysex.get(message);
                RawEvent::SysEx(clap_event_midi_sysex {
                    header: header(size_of::<clap_event_midi_sysex>(), CLAP_EVENT_MIDI_SYSEX, time),
                    port_index: 0,
                    buffer: bytes.as_ptr(),
                    size: u32::try_from(bytes.len()).unwrap_or(0),
                })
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
    // the session; the rest is ignored. An event marked `CLAP_EVENT_DONT_RECORD` still reaches the session,
    // but is never recorded as automation.
    if list.is_null() || event.is_null() {
        return true;
    }
    // SAFETY: CLAP passes a valid event header for the duration of the call.
    let h = unsafe { &*event };
    if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
        return true;
    }
    let recorded = h.flags & CLAP_EVENT_DONT_RECORD == 0;
    let report = match h.type_ {
        CLAP_EVENT_PARAM_VALUE if h.size as usize >= size_of::<clap_event_param_value>() => {
            // SAFETY: the header says this is a complete `clap_event_param_value` (type and size checked).
            let e = unsafe { &*event.cast::<clap_event_param_value>() };
            if !e.value.is_finite() {
                return true;
            }
            if recorded { Report::Value(e.param_id, e.value) } else { Report::Unrecorded(e.param_id, e.value) }
        }
        CLAP_EVENT_PARAM_GESTURE_BEGIN | CLAP_EVENT_PARAM_GESTURE_END if h.size as usize >= size_of::<clap_event_param_gesture>() => {
            // SAFETY: the header says this is a complete `clap_event_param_gesture` (type and size checked).
            let id = unsafe { &*event.cast::<clap_event_param_gesture>() }.param_id;
            // An end always counts, whatever its flags: a control is never left held.
            match (h.type_ == CLAP_EVENT_PARAM_GESTURE_BEGIN, recorded) {
                (true, true) => Report::Begin(id, None),
                (true, false) => Report::Aside(id),
                (false, _) => Report::End(id),
            }
        }
        _ => return true,
    };
    // SAFETY: `ctx` is null or the `ReportSink` on `process`'s stack frame, alive and borrowed by
    // nobody else for the duration of the plugin call.
    if let Some(sink) = unsafe { ((*list).ctx as *mut ReportSink<'_>).as_mut() } {
        // A grab while the window opens is not a hand, whenever the UI reads it.
        let report = match report {
            Report::Begin(id, _) if sink.opening.covers_now() => Report::Aside(id),
            r => r,
        };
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
    use super::{
        CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_DONT_RECORD, CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END, CLAP_EVENT_PARAM_VALUE,
        GESTURE_CAP, HostSet, Opening, Report, ReportSink, VALUE_CAP, clap_event_header, clap_event_param_gesture, clap_event_param_value,
        clap_output_events, hand_over, out_events_try_push, queue_report, take_report,
    };
    use soundcraft_dsp::GestureTracker;
    use std::time::Duration;

    /// What a plugin's `try_push` does with each of `events` (type, parameter, value, flags), in one block.
    fn pushed(opening: &Opening, events: &[(u16, u32, f64, u32)]) -> Vec<Report> {
        let host_set = HostSet::new(&[]);
        let mut queue = Vec::with_capacity(64);
        let mut sink = ReportSink { queue: &mut queue, host_set: &host_set, opening };
        let list = clap_output_events { ctx: (&mut sink as *mut ReportSink<'_>).cast(), try_push: Some(out_events_try_push) };
        for &(type_, param_id, value, flags) in events {
            let header = |size: usize| clap_event_header { size: size as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags };
            // SAFETY: `list` and the events live through the call, and `ctx` is the sink above.
            let took = unsafe {
                if type_ == CLAP_EVENT_PARAM_VALUE {
                    let e = clap_event_param_value {
                        header: header(size_of::<clap_event_param_value>()),
                        param_id,
                        cookie: std::ptr::null_mut(),
                        note_id: -1,
                        port_index: -1,
                        channel: -1,
                        key: -1,
                        value,
                    };
                    out_events_try_push(&list, &e.header)
                } else {
                    let e = clap_event_param_gesture { header: header(size_of::<clap_event_param_gesture>()), param_id };
                    out_events_try_push(&list, &e.header)
                }
            };
            assert!(took);
        }
        queue
    }

    const PAST: Duration = Duration::ZERO;

    #[test]
    fn a_value_marked_not_to_be_recorded_reaches_the_session_but_no_gesture() {
        const FLAGGED: u32 = CLAP_EVENT_DONT_RECORD;
        let opening = Opening::default();
        let events = [
            (CLAP_EVENT_PARAM_GESTURE_BEGIN, 1, 0.0, 0),
            (CLAP_EVENT_PARAM_VALUE, 1, 0.25, FLAGGED),
            (CLAP_EVENT_PARAM_VALUE, 1, 0.5, 0),
            (CLAP_EVENT_PARAM_GESTURE_BEGIN, 2, 0.0, FLAGGED),
            (CLAP_EVENT_PARAM_VALUE, 2, 0.75, 0),
            (CLAP_EVENT_PARAM_GESTURE_END, 2, 0.0, FLAGGED),
            (CLAP_EVENT_PARAM_GESTURE_END, 1, 0.0, FLAGGED),
        ];
        let seen = pushed(&opening, &events);
        assert_eq!(
            seen,
            [
                Report::Begin(1, None),
                Report::Unrecorded(1, 0.25),
                Report::Value(1, 0.5),
                Report::Aside(2),
                Report::Value(2, 0.75),
                Report::End(2),
                Report::End(1),
            ],
            "an end counts whatever its flags, so a control is never left held"
        );
        let mut t = GestureTracker::default();
        for r in seen {
            match r {
                Report::Value(id, v) => t.change(id, v),
                Report::Unrecorded(id, v) => t.change_unrecorded(id, v),
                Report::Begin(id, _) => t.begin(id, true),
                Report::Aside(id) => t.begin_aside(id),
                Report::End(id) => t.end(id),
            }
        }
        let got = t.take(|_| 1.0);
        assert_eq!(
            got.iter().map(|g| (g.id, g.value, g.held)).collect::<Vec<_>>(),
            [(1, 0.5, false)],
            "only what was not flagged; nothing left held"
        );
        assert!(t.take(|_| 1.0).is_empty());
    }

    #[test]
    fn a_grab_made_while_the_window_opened_stays_aside_when_the_ui_reads_it_late() {
        let opening = Opening::default();
        opening.begin();
        let events = [(CLAP_EVENT_PARAM_GESTURE_BEGIN, 1, 0.0, 0), (CLAP_EVENT_PARAM_VALUE, 1, 0.5, 0), (CLAP_EVENT_PARAM_GESTURE_END, 1, 0.0, 0)];
        let seen = pushed(&opening, &events);
        assert_eq!(seen.first(), Some(&Report::Aside(1)));
        // Read after the opening time ran out.
        opening.end_in(PAST);
        let mut t = GestureTracker::default();
        for r in seen {
            match r {
                Report::Value(id, v) => t.change(id, v),
                Report::Aside(id) => t.begin_aside(id),
                Report::End(id) => t.end(id),
                other => panic!("{other:?}"),
            }
        }
        assert!(t.take(|_| 1.0).is_empty(), "the opening gesture is not recorded");
        let later = pushed(&opening, &events[..1]);
        assert_eq!(later, [Report::Begin(1, None)], "a grab after it is a hand");
    }

    #[test]
    fn a_large_preset_keeps_every_value_and_records_nothing() {
        let (mut reports, mut queue) = (Vec::with_capacity(super::super::EVENT_CAP), Vec::with_capacity(super::super::EDIT_CAP));
        for id in 0..65 {
            for r in [Report::Begin(id, None), Report::Value(id, 0.5), Report::End(id)] {
                take_report(&mut reports, r);
            }
        }
        hand_over(&mut reports, &mut queue);
        assert!(reports.is_empty());
        let values: Vec<u32> = queue.iter().filter_map(|r| if let Report::Value(id, _) = r { Some(*id) } else { None }).collect();
        assert_eq!(values, (0..65).collect::<Vec<_>>(), "all of them, in order");
        let mut t = GestureTracker::default();
        for r in queue {
            match r {
                Report::Value(id, v) => t.change(id, v),
                Report::Begin(id, _) => t.begin(id, true),
                Report::End(id) => t.end(id),
                other => panic!("{other:?}"),
            }
        }
        assert!(t.take(|_| 1.0).is_empty(), "a preset is no hand");
    }

    #[test]
    fn values_and_gestures_each_have_room_of_their_own() {
        let mut queue = Vec::with_capacity(super::super::EDIT_CAP);
        for id in 0..u32::try_from(GESTURE_CAP).unwrap() {
            assert!(queue_report(&mut queue, Report::Begin(id, None)));
        }
        assert!(!queue_report(&mut queue, Report::Begin(9_999, None)), "gestures are full");
        for id in 0..u32::try_from(VALUE_CAP).unwrap() {
            assert!(queue_report(&mut queue, Report::Value(id, 0.5)), "value {id}");
        }
        assert!(!queue_report(&mut queue, Report::Value(9_999, 0.5)), "values are full");
        assert_eq!(queue.len(), super::super::EDIT_CAP);
        assert_eq!(queue.capacity(), super::super::EDIT_CAP, "never grows");
    }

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
