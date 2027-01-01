//! What a MIDI clip starts with is played, also when the clip starts between two ticks.

use soundcraft_dsp::{Plugin, PluginInfo};
use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use soundcraft_mix::{INSTRUMENT_SLOT, MixEngine, PreparedInstance};
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, TrackKind};
use std::sync::{Arc, Mutex};

/// Samples in a tick at 120 BPM and 48 kHz.
const TICK: i64 = 25;
/// A block starts here, one sample after a tick.
const EDGE: i64 = 42 * 128;

/// Where in the session, and what: "on", "off" or "program".
type Heard = Vec<(i64, &'static str)>;

/// An instrument that writes down what it gets.
struct Log {
    inner: Box<dyn Plugin>,
    pos: Arc<Mutex<i64>>,
    heard: Arc<Mutex<Heard>>,
}

impl Log {
    fn push(&self, offset: usize, what: &'static str) {
        self.heard.lock().unwrap().push((*self.pos.lock().unwrap() + offset as i64, what));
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
    fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}
    fn note_on(&mut self, offset: usize, _note: u8, _velocity: u8) {
        self.push(offset, "on");
    }
    fn note_off(&mut self, offset: usize, _note: u8) {
        self.push(offset, "off");
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        if msg[0] & 0xF0 == 0xC0 {
            self.push(offset, "program");
        }
    }
}

struct Rig {
    s: Session,
    eng: MixEngine,
    pos: Arc<Mutex<i64>>,
    heard: Arc<Mutex<Heard>>,
}

impl Rig {
    /// A track with a clip at `start` that begins with a Program Change and a note of 48 ticks.
    fn new(start: i64) -> Self {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.log"));
        let sequence = Sequence {
            notes: vec![Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 48 }],
            ctrls: vec![CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Program, value: 24 }],
            ..Sequence::default()
        };
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "m", start, 24_000, sequence));
        let (pos, heard) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(Vec::new())));
        let log = Log { inner: soundcraft_dsp::create("gain").unwrap(), pos: Arc::clone(&pos), heard: Arc::clone(&heard) };
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        eng.adopt(vec![PreparedInstance { track: t, slot: INSTRUMENT_SLOT, id: "clap:test.log".into(), ch: 2, plugin: Box::new(log), values: None }]);
        Self { s, eng, pos, heard }
    }

    /// Plays from `from` to `to` in blocks of up to `block` samples, and returns what the instrument got.
    fn play(&mut self, from: i64, to: i64, block: i64) -> Heard {
        let mut out = vec![vec![0.0; 512]; 2];
        let mut at = from;
        while at < to {
            let frames = block.min(to - at);
            *self.pos.lock().unwrap() = at;
            self.eng.render(&self.s, at, frames as usize, &mut out);
            at += frames;
        }
        std::mem::take(&mut *self.heard.lock().unwrap())
    }
}

/// Checks that the clip at `start` began once: the patch first, then the note, neither before the clip
/// nor as much as a tick into it.
fn assert_began_once(heard: &Heard, start: i64, case: &str) {
    let what: Vec<&str> = heard.iter().map(|(_, what)| *what).collect();
    assert_eq!(what, ["program", "on", "off"], "clip at {start}, {case}");
    assert!(heard.iter().all(|(at, _)| *at >= start), "clip at {start}, {case}: {heard:?}");
    assert!(heard.iter().all(|(at, what)| *what == "off" || *at < start + TICK), "clip at {start}, {case}: {heard:?}");
}

#[test]
fn a_clip_begins_once_wherever_it_starts_between_two_ticks() {
    for start in EDGE..EDGE + TICK {
        for block in [64, 128, 512] {
            // Blocks that start on the edge, just before the clip or right with it.
            let heard = Rig::new(start).play(EDGE - 4 * block, EDGE + 2_048, block);
            assert_began_once(&heard, start, &format!("blocks of {block}"));
        }
    }
}

#[test]
fn a_clip_begins_once_after_a_jump_to_just_before_it() {
    // Eight samples after the edge. The jumps go to each sample from before the clip's first tick to its start.
    let start = EDGE + 8;
    let mut rig = Rig::new(start);
    for from in start - TICK..=start {
        assert_began_once(&rig.play(from, start + 2_048, 128), start, &format!("from {from}"));
    }
    // A loop that ends there leaves it for the next clip to play.
    for to in start - TICK..=start {
        assert_eq!(rig.play(to - 256, to, 128), [], "up to {to}");
    }
}
