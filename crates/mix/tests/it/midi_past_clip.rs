//! A MIDI note sounds for its whole length, also when its clip ends first (#1848): what the
//! instrument is told, and when.

use soundcraft_dsp::{Plugin, PluginInfo};
use soundcraft_midi::{Note, Sequence};
use soundcraft_mix::{INSTRUMENT_SLOT, MixEngine, PreparedInstance, render_range};
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, TrackId, TrackKind};
use soundcraft_time::Range;
use std::sync::{Arc, Mutex};

/// Samples in a quarter note (960 ticks) at 120 bpm and 48 kHz.
const Q: i64 = 24_000;
const BLOCK: usize = 512;

/// `(samples since the start of the run, pitch, on)`.
type Heard = Vec<(i64, u8, bool)>;

/// Stands for the modulation wheel where [`Heard`] has a pitch.
const CTRL: u8 = 255;
/// And for the pedal going down.
const PEDAL: u8 = 254;

/// An instrument that writes down the notes it gets, and the modulation wheel.
struct Log {
    inner: Box<dyn Plugin>,
    at: i64,
    heard: Arc<Mutex<Heard>>,
}

impl Log {
    fn push(&self, offset: usize, pitch: u8, on: bool) {
        self.heard.lock().unwrap().push((self.at + offset as i64, pitch, on));
    }
}

impl Plugin for Log {
    fn info(&self) -> &'static PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, _id: &str, _v: f32) -> bool {
        false
    }
    fn param(&self, _id: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _io: &mut [Vec<f32>], frames: usize) {
        self.at += frames as i64;
    }
    fn note_on(&mut self, offset: usize, note: u8, _velocity: u8) {
        self.push(offset, note, true);
    }
    fn note_off(&mut self, offset: usize, note: u8) {
        self.push(offset, note, false);
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        if msg[..2] == [0xB0, 1] {
            self.push(offset, CTRL, true);
        }
        if msg[..2] == [0xB0, 64] && msg[2] >= 64 {
            self.push(offset, PEDAL, true);
        }
    }
}

struct Rig {
    s: Session,
    t: TrackId,
    eng: MixEngine,
    heard: Arc<Mutex<Heard>>,
    ran: i64,
}

impl Rig {
    /// A track with a MIDI clip for each `(start, end, notes)`: clip edges in samples, notes as
    /// `(pitch, start, length)` in ticks from the clip's start.
    fn new(clips: &[(i64, i64, &[(u8, i64, i64)])]) -> Self {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.log"));
        for (start, end, notes) in clips {
            let id = s.new_clip_id();
            let clip = Clip::midi(id, "m", *start, end - start, sequence(notes));
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        let log = Log { inner: soundcraft_dsp::create("gain").unwrap(), at: 0, heard: Arc::clone(&heard) };
        let mut eng = MixEngine::new(48_000.0, BLOCK);
        eng.set_external_instances(true);
        eng.adopt(vec![PreparedInstance { track: t, slot: INSTRUMENT_SLOT, id: "clap:test.log".into(), ch: 2, plugin: Box::new(log), values: None }]);
        Self { s, t, eng, heard, ran: 0 }
    }

    /// Play from `from` to about `to`. The notes heard, at their positions in the session.
    fn play(&mut self, from: i64, to: i64) -> Heard {
        let mut out = vec![vec![0.0; BLOCK]; 2];
        let shift = from - self.ran;
        let mut pos = from;
        while pos < to {
            self.eng.render(&self.s, pos, BLOCK, &mut out);
            pos += BLOCK as i64;
        }
        self.ran += pos - from;
        std::mem::take(&mut *self.heard.lock().unwrap()).into_iter().map(|(at, p, on)| (at + shift, p, on)).collect()
    }

    fn clips(&mut self) -> &mut Vec<Clip> {
        &mut self.s.track_mut(self.t).unwrap().playlist_mut().unwrap().clips
    }
}

fn sequence(notes: &[(u8, i64, i64)]) -> Sequence {
    let notes = notes.iter().map(|&(pitch, start, length)| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length }).collect();
    Sequence { notes, ..Default::default() }
}

#[test]
fn a_note_ends_at_its_own_end_after_its_clip() {
    // Alone, before a clip with other notes, and before a muted clip.
    let mut alone = Rig::new(&[(0, Q, &[(60, 480, 2400)])]);
    assert_eq!(alone.play(0, 4 * Q), [(Q / 2, 60, true), (3 * Q, 60, false)]);
    let mut rig = Rig::new(&[(0, Q, &[(60, 480, 2400)]), (Q, 4 * Q, &[(64, 960, 480)])]);
    assert_eq!(rig.play(0, 4 * Q), [(Q / 2, 60, true), (2 * Q, 64, true), (2 * Q + Q / 2, 64, false), (3 * Q, 60, false)]);
    let mut rig = Rig::new(&[(0, Q, &[(60, 480, 2400)]), (Q, 4 * Q, &[(60, 960, 480)])]);
    rig.clips()[1].muted = true;
    assert_eq!(rig.play(0, 4 * Q), [(Q / 2, 60, true), (3 * Q, 60, false)]);
}

#[test]
fn a_note_that_starts_after_its_clip_ends_stays_silent() {
    let mut rig = Rig::new(&[(0, Q, &[(60, 960, 480), (62, 1200, 480)])]);
    assert_eq!(rig.play(0, 3 * Q), []);
    assert_eq!(rig.play(Q + Q / 4, 3 * Q), []);
}

#[test]
fn the_same_pitch_in_the_next_clip_takes_over_from_a_ringing_note() {
    // Two copies of a clip whose note is longer than the clip, then a rest.
    let notes: &[(u8, i64, i64)] = &[(60, 240, 1440)];
    let mut rig = Rig::new(&[(0, Q, notes), (Q, 2 * Q, notes)]);
    let second = Q + Q / 4;
    let want = [(Q / 4, 60, true), (second, 60, false), (second, 60, true), (second + Q * 3 / 2, 60, false)];
    assert_eq!(rig.play(0, 4 * Q), want);
    // From inside the second note there is one note to strike, not two.
    assert_eq!(rig.play(2 * Q, 4 * Q), [(2 * Q, 60, true), (second + Q * 3 / 2, 60, false)]);
    // A ringing note that is over just before the next one, inside the same block, keeps its end.
    let mut rig = Rig::new(&[(0, Q, &[(60, 0, 1000)]), (Q, 2 * Q, &[(60, 43, 100)])]);
    assert_eq!(rig.play(0, 2 * Q), [(0, 60, true), (25_000, 60, false), (25_075, 60, true), (27_575, 60, false)]);
}

#[test]
fn notes_of_one_pitch_that_overlap_are_struck_as_before() {
    // In one clip that ends before they do: both, with no end in between.
    let mut rig = Rig::new(&[(0, Q, &[(60, 0, 1920), (60, 480, 1920)])]);
    assert_eq!(rig.play(0, 3 * Q), [(0, 60, true), (Q / 2, 60, true), (2 * Q + Q / 2, 60, false)]);
    // In a clip that lies over a longer one whose note ends inside it.
    let mut rig = Rig::new(&[(0, 4 * Q, &[(60, 0, 2880)]), (Q, 2 * Q, &[(60, 0, 480)])]);
    assert_eq!(rig.play(0, 4 * Q), [(0, 60, true), (Q, 60, true), (Q + Q / 2, 60, false), (3 * Q, 60, false)]);
}

#[test]
fn playing_from_inside_a_ringing_note_strikes_it() {
    let mut rig = Rig::new(&[(0, Q, &[(60, 480, 2400), (64, 0, 480)]), (Q, 2 * Q, &[(67, 0, 240)])]);
    let after = 2 * Q + 100;
    assert_eq!(rig.play(after, 4 * Q), [(after, 60, true), (3 * Q, 60, false)]);
    // Right at the end of its clip, and once it is over.
    assert_eq!(rig.play(2 * Q, 4 * Q), [(2 * Q, 60, true), (3 * Q, 60, false)]);
    assert_eq!(rig.play(3 * Q, 4 * Q), []);
    // Nor when a note of the same pitch, over by now, had taken its place.
    let mut rig = Rig::new(&[(0, Q, &[(60, 0, 4800)]), (Q, 2 * Q, &[(60, 0, 480)])]);
    assert_eq!(rig.play(3 * Q, 6 * Q), []);
}

#[test]
fn stopping_while_a_note_rings_past_its_clip_ends_it() {
    let mut rig = Rig::new(&[(0, Q, &[(60, 480, 9600)])]);
    assert_eq!(rig.play(0, 2 * Q), [(Q / 2, 60, true)]);
    rig.eng.monitor_only = true;
    rig.s.track_mut(rig.t).unwrap().mixer.input_monitor = true;
    assert_eq!(rig.play(2 * Q, 2 * Q + 1).iter().map(|h| (h.1, h.2)).collect::<Vec<_>>(), [(60, false)]);
    assert_eq!(rig.play(2 * Q, 3 * Q), []);
}

#[test]
fn a_clip_changed_while_its_note_sounds_leaves_nothing_hanging() {
    // Trimmed to before the playhead, and the note made longer: both while the note sounds.
    let mut rig = Rig::new(&[(0, 4 * Q, &[(60, 0, 1920)])]);
    assert_eq!(rig.play(0, Q), [(0, 60, true)]);
    rig.clips()[0].trim_end_to(Q / 2);
    let heard = rig.play_on(4 * Q);
    assert_eq!(heard, [(2 * Q, 60, false)]);
    let mut rig = Rig::new(&[(0, 3 * Q, &[(60, 0, 1920)])]);
    assert_eq!(rig.play(0, Q), [(0, 60, true)]);
    if let soundcraft_model::ClipContent::Midi { sequence } = &mut rig.clips()[0].content {
        sequence.notes[0].length = 3840;
    }
    assert_eq!(rig.play_on(5 * Q), [(4 * Q, 60, false)]);
}

impl Rig {
    /// Go on from where the first [`Self::play`] from 0 stopped.
    fn play_on(&mut self, to: i64) -> Heard {
        self.play(self.ran, to)
    }
}

#[test]
fn a_clip_cut_inside_a_held_note_sounds_as_it_did() {
    let session = |cut: bool| {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("subtractive_synth"));
        let (a, b) = (s.new_clip_id(), s.new_clip_id());
        let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
        let held = (60, 0, 2880);
        if cut {
            clips.push(Clip::midi(a, "l", 0, Q, sequence(&[held])));
            clips.push(Clip::midi(b, "r", Q, 3 * Q, sequence(&[(64, 480, 480)])));
        } else {
            clips.push(Clip::midi(a, "whole", 0, 4 * Q, sequence(&[held, (64, 1440, 480)])));
        }
        s
    };
    let range = Range::new(0, 4 * Q);
    let (whole, cut) = (render_range(&session(false), range, BLOCK), render_range(&session(true), range, BLOCK));
    let loud = whole[0].iter().fold(0.0_f32, |p, x| p.max(x.abs()));
    let apart = whole[0].iter().zip(&cut[0]).fold(0.0_f32, |p, (a, b)| p.max((a - b).abs()));
    assert!(loud > 0.01, "the synth sounds: {loud}");
    assert!(apart < loud * 1e-4, "{apart} of {loud}");
}

#[test]
fn a_ringing_note_follows_edits_to_its_clip() {
    let tail = || {
        let mut rig = Rig::new(&[(0, Q, &[(60, 480, 9600)])]);
        assert_eq!(rig.play(0, 2 * Q), [(Q / 2, 60, true)]);
        rig
    };
    let off = |heard: Heard| match heard[..] {
        [(at, 60, false)] => at,
        _ => panic!("one end: {heard:?}"),
    };
    // Its clip deleted or muted, or the note itself deleted: it ends at once.
    let edits: [fn(&mut Vec<Clip>); 3] =
        [Vec::clear, |c| c[0].muted = true, |c| c[0].content = soundcraft_model::ClipContent::Midi { sequence: sequence(&[]) }];
    for edit in edits {
        let mut rig = tail();
        let now = rig.ran;
        edit(rig.clips());
        assert_eq!(off(rig.play_on(4 * Q)), now);
    }
    // Made shorter: it ends at its new end, or at once if that is over.
    for (length, end) in [(2400, Some(3 * Q)), (960, None)] {
        let mut rig = tail();
        let now = rig.ran;
        rig.clips()[0].content = soundcraft_model::ClipContent::Midi { sequence: sequence(&[(60, 480, length)]) };
        assert_eq!(off(rig.play_on(4 * Q)), end.unwrap_or(now));
    }
    // It never takes the end of an older note that it had replaced.
    let mut rig = Rig::new(&[(0, Q, &[(60, 0, 9600)]), (Q, 4 * Q, &[(60, 0, 1920)])]);
    rig.play(0, 2 * Q);
    let now = rig.ran;
    rig.clips()[1].content = soundcraft_model::ClipContent::Midi { sequence: sequence(&[(60, 0, 480)]) };
    assert_eq!(off(rig.play_on(12 * Q)), now);
    let mut rig = Rig::new(&[(0, Q, &[(60, 0, 9600)]), (Q, 2 * Q, &[(60, 0, 3840)])]);
    rig.play(0, 3 * Q);
    let now = rig.ran;
    rig.clips()[1].muted = true;
    assert_eq!(off(rig.play_on(12 * Q)), now);
    // Of two notes in a clip that is split between them, the one that sounds keeps its end.
    let mut rig = Rig::new(&[(0, Q, &[(60, 0, 4800), (60, 480, 1440)])]);
    rig.play(0, Q + Q / 4);
    let id = rig.s.new_clip_id();
    rig.clips()[0].trim_end_to(Q / 4);
    rig.clips().push(Clip::midi(id, "right", Q / 4, Q * 3 / 4, sequence(&[(60, 240, 1440)])));
    assert_eq!(off(rig.play_on(6 * Q)), 2 * Q);
    // The same note in a new clip, as after a consolidate, plays on.
    let mut rig = tail();
    let id = rig.s.new_clip_id();
    *rig.clips() = vec![Clip::midi(id, "new", 0, 8 * Q, sequence(&[(60, 480, 2400)]))];
    assert_eq!(off(rig.play_on(4 * Q)), 3 * Q);
    // Its clip moved a little: it plays on, in its clip as well as after it.
    for clip_end in [Q, 4 * Q] {
        let mut rig = Rig::new(&[(0, clip_end, &[(60, 480, 2400)])]);
        rig.play(0, 2 * Q);
        rig.clips()[0].start += 100;
        assert_eq!(off(rig.play_on(4 * Q)), 3 * Q + 100);
    }
}

#[test]
fn the_note_that_starts_last_goes_on_whatever_clip_comes_first() {
    // The first clip holds the later note: from inside its tail it is the one that sounds.
    let clips: &[(i64, i64, &[(u8, i64, i64)])] = &[(0, 2 * Q, &[(60, 1440, 2400)]), (Q, Q + Q / 2, &[(60, 0, 960)])];
    let end = 4 * Q;
    assert_eq!(Rig::new(clips).play(2 * Q + Q / 2, 5 * Q), [(2 * Q + Q / 2, 60, true), (end, 60, false)]);
    assert_eq!(Rig::new(clips).play(0, 5 * Q).last(), Some(&(end, 60, false)));
    // Both start in one block (512 samples from 12,288).
    let mut rig = Rig::new(&[(0, Q, &[(60, 510, 1920)]), (Q / 2, Q + 1000, &[(60, 20, 960)])]);
    let heard = rig.play(0, 4 * Q);
    assert_eq!(heard.iter().filter(|h| h.2).count(), 2);
    assert_eq!(heard.last(), Some(&((510 + 1920) * 25, 60, false)));
}

#[test]
fn the_last_note_ends_where_playback_ends_it() {
    let long = 48_000 * 600;
    // The next clip's short note takes over from a long one.
    let mut rig = Rig::new(&[(0, Q, &[(60, 0, 9600)]), (Q, 2 * Q, &[(60, 0, 480)])]);
    let last = rig.play(0, 11 * Q).last().unwrap().0;
    assert_eq!(soundcraft_mix::notes_end(&rig.s, rig.s.track(rig.t).unwrap(), long), last);
    // A note that starts right before an end between two ticks counts as well.
    let mut rig = Rig::new(&[(0, Q + 12, &[(60, 960, 3840)])]);
    let last = rig.play(0, 6 * Q).last().unwrap().0;
    assert_eq!(soundcraft_mix::notes_end(&rig.s, rig.s.track(rig.t).unwrap(), long), last);
    // The limit counts from each note's own clip.
    let rig = Rig::new(&[(0, Q, &[(60, 0, i64::MAX)]), (20 * Q, 21 * Q, &[(64, 0, 480)])]);
    assert_eq!(soundcraft_mix::notes_end(&rig.s, rig.s.track(rig.t).unwrap(), 30 * Q), 31 * Q);
}

#[test]
fn a_ringing_note_ends_where_a_shorter_one_of_its_pitch_does() {
    // The note that started first ends in its clip, while the second one rings on past its own. Instruments end
    // notes by pitch, so that note-off ends both.
    let clips: &[(i64, i64, &[(u8, i64, i64)])] = &[(0, 2 * Q, &[(60, 0, 1440)]), (0, Q, &[(60, 480, 9600)])];
    let mut rig = Rig::new(clips);
    let last = rig.play(0, 12 * Q).last().copied().unwrap();
    assert_eq!(last, (Q + Q / 2, 60, false));
    assert_eq!(soundcraft_mix::notes_end(&rig.s, rig.s.track(rig.t).unwrap(), 48_000 * 600), last.0);
    assert_eq!(Rig::new(clips).play(3 * Q, 12 * Q), [], "nor does it sound when playback starts later");
    // One that ended before it started leaves it alone.
    let mut rig = Rig::new(&[(0, 2 * Q, &[(60, 0, 480)]), (0, Q, &[(60, 480, 9600)])]);
    let last = rig.play(0, 12 * Q).last().unwrap().0;
    assert!(last > 10 * Q);
    assert_eq!(soundcraft_mix::notes_end(&rig.s, rig.s.track(rig.t).unwrap(), 48_000 * 600), last);
}

#[test]
fn a_pedal_pressed_as_a_ringing_note_ends_does_not_catch_it() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("subtractive_synth"));
    let pedal = soundcraft_midi::CtrlEvent { channel: 0, tick: 960, kind: soundcraft_midi::CtrlKind::Cc(64), value: 127 };
    let right = Sequence { ctrls: vec![pedal], ..Default::default() };
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
    clips.push(Clip::midi(a, "l", 0, Q, sequence(&[(60, 0, 1920)])));
    clips.push(Clip::midi(b, "r", Q, 7 * Q, right));
    let peak = |from: i64| render_range(&s, Range::new(from, from + Q), BLOCK)[0].iter().fold(0.0_f32, |p, x| p.max(x.abs()));
    let whole = render_range(&s, Range::new(0, 7 * Q), BLOCK);
    assert!(peak(Q / 2) > 0.01, "the note sounds");
    assert!(whole[0][5 * Q as usize..].iter().all(|x| x.abs() < 1e-4), "and is over after its end");
}

/// `count` notes of one tick each on other pitches than 60, from tick 0, `at_once` at a time.
fn crowd(count: usize, at_once: usize) -> Vec<(u8, i64, i64)> {
    (0..count).map(|i| (61 + (i % 60) as u8, (i / at_once) as i64, 1)).collect()
}

#[test]
fn the_note_that_starts_last_goes_on_in_a_crowded_block() {
    // The first clip has the later note, before or after more events than are put in order at once.
    // In the third block, so that playback has started by then.
    let start = 2 * BLOCK as i64;
    for first in [true, false] {
        let mut notes = crowd(600, 30);
        notes.insert(if first { 0 } else { notes.len() }, (60, 18, 1920));
        let mut rig = Rig::new(&[(start, start + 500, &notes), (start, start + 500, &[(60, 3, 960)])]);
        let heard: Heard = rig.play(0, 4 * Q).into_iter().filter(|h| h.1 == 60).collect();
        assert_eq!(heard.iter().filter(|h| h.2).count(), 2, "{first}");
        let base = rig.s.tempo.samples_to_ticks(start, rig.s.sample_rate);
        let end = rig.s.tempo.tick_to_samples(base + 18 + 1920, rig.s.sample_rate);
        assert_eq!(heard.last(), Some(&(end, 60, false)), "{first}");
    }
}

#[test]
fn the_note_that_starts_last_goes_on_in_a_crowd_on_one_sample() {
    // At this tempo and sample rate two ticks fall on one sample. The later one starts last.
    let start = 2 * BLOCK as i64;
    let mut notes = crowd(600, 600);
    notes.insert(0, (60, 2, 9600));
    let mut rig = Rig::new(&[(start, start + 100, &notes), (start, start + 100, &[(60, 1, 4800)])]);
    rig.s.tempo = soundcraft_time::TempoMap::new(999.0, 4, 4).unwrap();
    rig.s.sample_rate = soundcraft_time::SampleRate::new(8000).unwrap();
    let base = rig.s.tempo.samples_to_ticks(start, rig.s.sample_rate);
    let at = |tick| rig.s.tempo.tick_to_samples(base + tick, rig.s.sample_rate);
    let end = at(9602);
    assert_eq!(at(1), at(2), "both start on one sample, where the 600 notes end");
    assert_eq!(rig.play(0, end + 1000).last(), Some(&(end, 60, false)));
}

#[test]
fn a_crowded_block_plays_like_short_ones() {
    let left = crowd(600, 40);
    let right: Vec<_> = (0..300_i64).map(|i| (60 + (i % 7) as u8, i % 13, 5 + i % 90)).collect();
    let render = |block: usize| {
        let mut rig = Rig::new(&[(0, 300, &left), (75, 250, &right)]);
        let mut out = vec![vec![0.0; BLOCK]; 2];
        let mut pos = 0;
        while pos < 4096 {
            rig.eng.render(&rig.s, pos, block, &mut out);
            pos += block as i64;
        }
        let mut heard = std::mem::take(&mut *rig.heard.lock().unwrap());
        // Across samples the instrument sorts by time itself.
        heard.sort_by_key(|h| h.0);
        heard
    };
    let short = render(1);
    assert!(short.len() > 1000);
    assert_eq!(render(BLOCK), short);
}

#[test]
fn controllers_come_before_the_notes_of_their_sample_in_a_crowded_block() {
    for at_once in [30, 600] {
        let mut rig = Rig::new(&[(0, Q, &crowd(600, at_once))]);
        let ctrls = (0..20).map(|tick| soundcraft_midi::CtrlEvent { channel: 0, tick, kind: soundcraft_midi::CtrlKind::Cc(1), value: 64 }).collect();
        if let soundcraft_model::ClipContent::Midi { sequence } = &mut rig.clips()[0].content {
            sequence.ctrls = ctrls;
        }
        let heard = rig.play(0, 1000);
        assert_eq!(heard.iter().filter(|h| h.1 == CTRL).count(), 20);
        for (i, h) in heard.iter().enumerate().filter(|(_, h)| h.1 == CTRL) {
            assert!(!heard[..i].iter().any(|n| n.0 == h.0 && n.1 != CTRL && n.2), "{at_once}: a note was struck before the controller at {}", h.0);
        }
    }
}

#[test]
fn a_clip_that_starts_between_ticks_keeps_its_first_note_in_a_crowded_block() {
    // Its first tick is on a sample right before the clip, wherever the crowded block is divided.
    let start = 2 * BLOCK as i64;
    for second in (start + 1..start + 400).step_by(3) {
        let mut rig = Rig::new(&[(start, start + 500, &crowd(800, 40)), (second, second + Q, &[(60, 0, 480)])]);
        let alone = Rig::new(&[(second, second + Q, &[(60, 0, 480)])]).play(0, 2 * Q);
        let heard: Heard = rig.play(0, 2 * Q).into_iter().filter(|h| h.1 == 60).collect();
        assert_eq!(heard, alone, "clip at {second}");
    }
}

#[test]
fn notes_end_before_the_controllers_of_a_crowded_sample() {
    let start = 2 * BLOCK as i64;
    // 300 notes end where 300 start, and so do two that come last in the clip.
    let mut notes: Vec<_> = (0..300).map(|i| (61 + (i % 60) as u8, 0, 960)).collect();
    notes.extend((0..300).map(|i| (61 + (i % 60) as u8, 960, 480)));
    notes.extend([(50, 0, 960), (51, 480, 480)]);
    let mut rig = Rig::new(&[(start, start + 2 * Q, &notes)]);
    if let soundcraft_model::ClipContent::Midi { sequence } = &mut rig.clips()[0].content {
        sequence.ctrls = vec![soundcraft_midi::CtrlEvent { channel: 0, tick: 960, kind: soundcraft_midi::CtrlKind::Cc(1), value: 64 }];
    }
    let heard = rig.play(0, start + Q + 1000);
    let ctrl = heard.iter().position(|h| h.1 == CTRL).unwrap();
    let at = heard[ctrl].0;
    for pitch in [50, 51, 61, 120] {
        assert!(heard[..ctrl].contains(&(at, pitch, false)), "{pitch} ends before the controller");
    }
    let after: Heard = heard[ctrl + 1..].iter().filter(|h| h.0 == at).copied().collect();
    assert_eq!(after.iter().filter(|h| h.2).count(), 300);
    assert!(after.iter().all(|h| h.2), "only notes that start follow it");
}

#[test]
fn a_pedal_waits_for_the_notes_that_end_on_its_crowded_sample() {
    // At this tempo and sample rate two ticks fall on one sample. More long notes than are put in order at once start
    // on the first, before a note that ends on the second, where the pedal goes down.
    let start = 2 * BLOCK as i64;
    let pedal = soundcraft_midi::CtrlEvent { channel: 0, tick: 2, kind: soundcraft_midi::CtrlKind::Cc(64), value: 127 };
    let heard = |clips: &[(i64, i64, &[(u8, i64, i64)])]| {
        let mut rig = Rig::new(clips);
        rig.s.tempo = soundcraft_time::TempoMap::new(999.0, 4, 4).unwrap();
        rig.s.sample_rate = soundcraft_time::SampleRate::new(8000).unwrap();
        let base = rig.s.tempo.samples_to_ticks(start, rig.s.sample_rate);
        let at = |tick| rig.s.tempo.tick_to_samples(base + tick, rig.s.sample_rate);
        assert_eq!(at(1), at(2));
        if let soundcraft_model::ClipContent::Midi { sequence } = &mut rig.clips()[0].content {
            sequence.ctrls = vec![pedal];
        }
        rig.play(0, 4 * BLOCK as i64)
    };
    let index = |heard: &Heard, what: (u8, bool)| heard.iter().position(|h| (h.1, h.2) == what).unwrap();
    let mut notes: Vec<_> = (0..1200).map(|i| (61 + (i % 60) as u8, 1, 4800)).collect();
    let long = heard(&[(start, start + 500, &notes)]);
    assert!(index(&long, (PEDAL, true)) < index(&long, (61, true)), "nothing ends there, so the pedal comes before the notes");
    notes.push((60, 1, 1));
    let own_end = heard(&[(start, start + 500, &notes)]);
    assert!(index(&own_end, (60, false)) < index(&own_end, (PEDAL, true)), "its own end");
    // It rings on past its clip, but a note of the other clip takes over from it.
    *notes.last_mut().unwrap() = (60, 2, 4800);
    let taken_over = heard(&[(start, start + 500, &notes), (start, start + 100, &[(60, 1, 4800)])]);
    assert!(index(&taken_over, (60, false)) < index(&taken_over, (PEDAL, true)), "taken over");
    // The note is long, but a short one of its pitch that started earlier ends on the second tick, and ends both.
    let mut ended_by = |short: (u8, i64, i64)| {
        *notes.last_mut().unwrap() = (60, 1, 4800);
        notes.push(short);
        let heard = heard(&[(start, start + 500, &notes)]);
        notes.pop();
        heard
    };
    let other_end = ended_by((60, 0, 2));
    let offs = other_end.iter().filter(|h| (h.1, h.2) == (60, false)).count();
    let before = other_end[..index(&other_end, (PEDAL, true))].iter().filter(|h| (h.1, h.2) == (60, false)).count();
    assert_eq!((before, offs), (2, 2), "the end of another note of its pitch");
    // One that is over before the long note starts leaves it alone.
    let over_before = ended_by((60, 0, 1));
    assert!(index(&over_before, (PEDAL, true)) < index(&over_before, (61, true)), "the long note goes on");
    for h in [&long, &own_end, &taken_over, &other_end, &over_before] {
        assert_eq!(h.iter().filter(|h| h.1 == PEDAL).count(), 1);
    }
}

#[test]
fn a_note_that_is_taken_over_ends_before_the_controllers_of_a_crowded_sample() {
    // A note rings on past its clip. The one that takes over from it starts last of 601 on one sample.
    let start = 2 * BLOCK as i64;
    let mut notes = crowd(600, 600);
    notes.push((60, 0, 480));
    let mut rig = Rig::new(&[(0, start - 100, &[(60, 0, 9600)]), (start, start + Q, &notes)]);
    if let soundcraft_model::ClipContent::Midi { sequence } = &mut rig.clips()[1].content {
        sequence.ctrls = vec![soundcraft_midi::CtrlEvent { channel: 0, tick: 0, kind: soundcraft_midi::CtrlKind::Cc(1), value: 64 }];
    }
    let heard = rig.play(0, 4 * BLOCK as i64);
    let ctrl = heard.iter().position(|h| h.1 == CTRL).unwrap();
    let ended = heard.iter().position(|h| h.1 == 60 && !h.2).unwrap();
    assert!(ended < ctrl, "the old note ends before the controller: {ended}, {ctrl}");
    assert_eq!(heard[ended].0, heard[ctrl].0);
}

#[test]
fn a_pedal_waits_for_a_note_that_another_ones_note_off_ends_on_its_crowded_sample() {
    // Playback starts on the sample where the short note ends. The long one of its pitch sounds since before, and
    // that note-off ends it too.
    for others in [10, 600] {
        let mut notes: Vec<_> = (0..others).map(|i| (61 + (i % 60) as u8, 960, 4800)).collect();
        notes.extend([(60, 0, 960), (60, 480, 4800)]);
        let mut rig = Rig::new(&[(0, 8 * Q, &notes)]);
        if let soundcraft_model::ClipContent::Midi { sequence } = &mut rig.clips()[0].content {
            sequence.ctrls = vec![soundcraft_midi::CtrlEvent { channel: 0, tick: 960, kind: soundcraft_midi::CtrlKind::Cc(64), value: 127 }];
        }
        let heard = rig.play(Q, 2 * Q);
        let last = |what| heard.iter().rposition(|h| (h.1, h.2) == what).unwrap();
        assert!(last((60, false)) < last((PEDAL, true)), "with {others} other notes the pedal comes first and holds the long note");
    }
}
