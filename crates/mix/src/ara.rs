//! ARA inserts: a plugin that speaks ARA (Melodyne and the like), on the first insert of an audio track, reads the
//! track's clips itself and renders them edited. The mix takes each clip's sound from it in place of the recording;
//! clip gain, fades and clip effects apply as ever, and the inserts below it get the result.

use super::strip::{Block, Strip, apply_params};
use super::{ClipContent, Session, SourceAudio, TICKS_PER_QUARTER, Track, TrackKind};
use soundcraft_dsp::Transport;
use soundcraft_dsp::ara::{AraAudio, AraClip, AraMeter, AraSource, AraTempo, AraTrack};
use std::sync::Arc;

/// The insert an ARA plugin works as one on: the first, where nothing comes between it and the clips.
pub const ARA_SLOT: usize = 0;

/// Whether an insert on slot `slot` of `t` is told about the track's clips, if its plugin speaks ARA.
pub fn takes_ara(t: &Track, slot: usize) -> bool {
    t.kind == TrackKind::Audio && slot == ARA_SLOT
}

/// A recording of the pool.
struct Recording(Arc<SourceAudio>);

impl AraAudio for Recording {
    fn frames(&self) -> u64 {
        super::source_frames(&self.0) as u64
    }
    fn channels(&self) -> usize {
        self.0.buffer.channels.len()
    }
    fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
    fn read(&self, start: u64, out: &mut [Vec<f32>]) -> bool {
        let len = out.first().map_or(0, Vec::len);
        let Ok(at) = usize::try_from(start) else { return true };
        let Ok(got) = super::source_span(&self.0, at, len) else { return false };
        for (o, g) in out.iter_mut().zip(&got) {
            for (x, y) in o.iter_mut().zip(g) {
                *x = *y;
            }
        }
        true
    }
}

/// What an ARA plugin is told about track `t` of `s`.
pub fn ara_track(s: &Session, t: &Track) -> AraTrack {
    let clip = |c: &soundcraft_model::Clip| {
        let ClipContent::Audio { source, offset } = c.content else { return None };
        let audio = Arc::new(Recording(Arc::clone(s.pool.get(source)?)));
        let name = s.sources.iter().find(|x| x.id == source).map(|x| x.name.clone()).unwrap_or_default();
        Some(AraClip {
            id: c.id.0,
            name: c.name.clone(),
            source: AraSource { id: source.0, name, audio },
            offset,
            start: c.start,
            length: c.length,
            stretch: c.stretch,
            color: c.color,
        })
    };
    let mut clips: Vec<AraClip> = t.clips().iter().filter_map(clip).collect();
    clips.sort_by_key(|c| (c.start, c.id));
    let parked = t.playlists.iter().enumerate().filter(|(i, _)| *i != t.active_playlist).flat_map(|(_, p)| p.clips.iter().filter_map(clip)).collect();
    let (tempo, meters) = tempo_map(s);
    AraTrack {
        session: s.name.clone(),
        name: t.name.clone(),
        order: s.tracks.iter().position(|x| x.id == t.id).and_then(|i| i32::try_from(i).ok()).unwrap_or(0),
        color: t.color,
        sample_rate: s.sample_rate.as_f64(),
        clips,
        parked,
        tempo,
        meters,
    }
}

fn tempo_map(s: &Session) -> (Vec<AraTempo>, Vec<AraMeter>) {
    let quarter = TICKS_PER_QUARTER as f64;
    let (mut seconds, mut tick, mut bpm) = (0.0f64, 0i64, s.tempo.tempo_at_tick(0).max(1.0));
    let mut tempo = vec![AraTempo { seconds, quarters: 0.0 }];
    // The end of the last tempo is given by one more point, a long way on.
    let end = s.tempo.tempos().last().map_or(0, |e| e.tick).max(0).saturating_add(TICKS_PER_QUARTER * 4);
    for (at, next) in s.tempo.tempos().iter().filter(|e| e.tick > 0).map(|e| (e.tick, e.bpm.max(1.0))).chain([(end, 0.0)]) {
        seconds += (at - tick) as f64 / quarter * 60.0 / bpm;
        tempo.push(AraTempo { seconds, quarters: at as f64 / quarter });
        (tick, bpm) = (at, next);
    }
    let meter = |at: i64, m: &soundcraft_time::MeterEvent| AraMeter {
        quarters: at as f64 / quarter,
        numerator: i32::try_from(m.numerator).unwrap_or(4),
        denominator: i32::try_from(m.denominator).unwrap_or(4),
    };
    let mut meters = vec![meter(0, &s.tempo.meter_at_tick(0))];
    meters.extend(s.tempo.meters().iter().filter(|m| m.tick > 0).map(|m| meter(m.tick, m)));
    (tempo, meters)
}

/// Has the track's ARA plugin render the block's clips, for [`Strip::ara_clip`] to take them from. False when it has
/// none in use, and its clips play as recorded.
pub(crate) fn render(t: &Track, strip: &mut Strip, blk: Block, transport: &Transport) -> bool {
    let (Some(Some(ins)), Some(Some(slot))) = (t.mixer.inserts.get(ARA_SLOT), strip.plugins.get_mut(ARA_SLOT)) else { return false };
    if !takes_ara(t, ARA_SLOT) || !ins.active || ins.bypass || slot.failed || slot.plugin.ara().is_none() {
        return false;
    }
    apply_params(slot, ins, t, ARA_SLOT, blk.pos);
    slot.plugin.set_transport(transport);
    let Some(ara) = slot.plugin.ara() else { return false };
    ara.render(blk.frames);
    let sound = |c: &Vec<f32>| c.get(..blk.frames).unwrap_or(c).iter().fold(true, |ok, x| ok & x.is_finite());
    if (0..ara.lanes()).all(|l| ara.output(l).iter().all(sound)) {
        return true;
    }
    slot.failed = true;
    strip.failures.record(ARA_SLOT);
    false
}

/// Adds what the plugin puts out with the transport stopped: the notes its window auditions.
pub(crate) fn hear_editor(t: &Track, strip: &mut Strip, blk: Block, transport: &Transport) {
    if !render(t, strip, blk, transport) {
        return;
    }
    let Strip { plugins, buf, .. } = strip;
    let Some(ara) = plugins.get_mut(ARA_SLOT).and_then(Option::as_mut).and_then(|s| s.plugin.ara()) else { return };
    for lane in 0..ara.lanes() {
        for (d, x) in buf.iter_mut().zip(ara.output(lane)) {
            d.iter_mut().zip(x).take(blk.frames).for_each(|(d, x)| *d += *x);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ARA_SLOT, ara_track, takes_ara};
    use crate::{MixEngine, PreparedInstance};
    use craft_audio::AudioBuffer;
    use soundcraft_dsp::ara::AraRenderer;
    use soundcraft_dsp::{Plugin, PluginInfo, Transport};
    use soundcraft_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackKind};

    /// Plays each clip it was given at a steady level: its id over ten.
    struct Fake {
        inner: Box<dyn Plugin>,
        clips: Vec<u64>,
        out: Vec<Vec<Vec<f32>>>,
        playing: bool,
        level: f32,
    }

    impl AraRenderer for Fake {
        fn render(&mut self, frames: usize) {
            let (level, on) = (self.level, self.playing);
            for (id, lane) in self.clips.iter().zip(&mut self.out) {
                lane.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = if on { *id as f32 * level } else { 0.0 }));
            }
        }
        fn lane(&self, clip: u64) -> Option<usize> {
            self.clips.iter().position(|c| *c == clip)
        }
        fn lanes(&self) -> usize {
            self.clips.len()
        }
        fn output(&self, lane: usize) -> &[Vec<f32>] {
            &self.out[lane]
        }
    }

    impl Plugin for Fake {
        fn info(&self) -> &'static PluginInfo {
            self.inner.info()
        }
        fn prepare(&mut self, _: f32, block: usize, channels: usize) {
            self.out = vec![vec![vec![0.0; block]; channels]; self.clips.len()];
        }
        fn reset(&mut self) {}
        fn set_param(&mut self, _: &str, _: f32) -> bool {
            true
        }
        fn param(&self, _: &str) -> Option<f32> {
            None
        }
        fn process(&mut self, _: &mut [Vec<f32>], _: usize) {
            panic!("an ARA plugin gets no signal");
        }
        fn set_transport(&mut self, t: &Transport) {
            self.playing = t.playing;
        }
        fn ara(&mut self) -> Option<&mut dyn AraRenderer> {
            Some(self)
        }
    }

    /// A stereo audio track with two clips one after the other, 1000 samples each, of a recording at level 0.5.
    fn session() -> (Session, [u64; 2]) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        s.pool.insert(SourceId(5), std::sync::Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4000]; 2] })));
        let ids = [0, 1000].map(|at| {
            let id = s.new_clip_id();
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "c", SourceId(5), at, at, 1000));
            id.0
        });
        s.tracks[0].mixer.inserts[ARA_SLOT] = Some(Insert::new("clap:test.ara"));
        (s, ids)
    }

    fn render(s: &Session, clips: &[u64], level: f32) -> Vec<f32> {
        let mut plugin = Fake { inner: soundcraft_dsp::create("gain").unwrap(), clips: clips.to_vec(), out: Vec::new(), playing: false, level };
        plugin.prepare(48_000.0, 2000, 2);
        let mut eng = MixEngine::new(48_000.0, 2000);
        eng.set_external_instances(true);
        eng.adopt(vec![PreparedInstance { track: s.tracks[0].id, slot: ARA_SLOT, id: "clap:test.ara".into(), ch: 2, plugin: Box::new(plugin) }]);
        let mut out = vec![vec![0.0; 2000]; 2];
        eng.render(s, 0, 2000, &mut out);
        out.swap_remove(0)
    }

    #[test]
    fn clips_play_as_the_plugin_rendered_them_with_their_own_gain() {
        let (mut s, [a, b]) = session();
        s.tracks[0].playlist_mut().unwrap().clips[1].gain_db = -20.0;
        let mut plain = s.clone();
        plain.tracks[0].mixer.inserts[ARA_SLOT] = None;
        let (dry, wet) = (render(&plain, &[], 0.0), render(&s, &[a, b], 0.1));
        // The recording is at 0.5 and the plugin's clips at a tenth of their ids; the rest of the path is the same.
        for (at, id) in [(500, a), (1500, b)] {
            let want = id as f32 * 0.1 / 0.5;
            assert!((wet[at] / dry[at] - want).abs() < 1e-3, "clip {id}: {} for {want}", wet[at] / dry[at]);
        }
    }

    #[test]
    fn a_clip_the_plugin_does_not_render_and_a_bypassed_plugin_play_the_recording() {
        let (mut s, [a, b]) = session();
        let mut plain = s.clone();
        plain.tracks[0].mixer.inserts[ARA_SLOT] = None;
        let dry = render(&plain, &[], 0.0);
        let one = render(&s, &[a], 0.1);
        assert!((one[1500] - dry[1500]).abs() < 1e-6 && (one[500] - dry[500]).abs() > 1e-3);
        s.tracks[0].mixer.inserts[ARA_SLOT].as_mut().unwrap().bypass = true;
        assert_eq!(render(&s, &[a, b], 0.1), dry);
    }

    #[test]
    fn a_plugin_that_renders_no_number_is_taken_out_of_use() {
        let (s, [a, b]) = session();
        assert!(render(&s, &[a, b], f32::NAN).iter().all(|x| x.is_finite()));
    }

    #[test]
    fn the_track_is_described_with_its_clips_recordings_and_tempo() {
        let (mut s, [a, b]) = session();
        assert!(takes_ara(&s.tracks[0], 0) && !takes_ara(&s.tracks[0], 1));
        let mut other = s.tracks[0].playlists[0].clone();
        other.clips.truncate(1);
        s.tracks[0].playlists.push(other);
        let t = ara_track(&s, &s.tracks[0]);
        assert_eq!(t.clips.iter().map(|c| (c.id, c.offset, c.start, c.length)).collect::<Vec<_>>(), [(a, 0, 0, 1000), (b, 1000, 1000, 1000)]);
        assert_eq!(t.parked.len(), 1);
        let (first, last) = (t.tempo[0], t.tempo[t.tempo.len() - 1]);
        let bpm = (last.quarters - first.quarters) / (last.seconds - first.seconds) * 60.0;
        assert!((bpm - s.tempo.tempo_at_tick(0)).abs() < 1e-6);
        let audio = &t.clips[0].source.audio;
        assert_eq!((audio.frames(), audio.channels()), (4000, 2));
        let mut out = vec![vec![9.0; 10]; 2];
        assert!(audio.read(3995, &mut out));
        assert_eq!(out[0][..5], [0.5; 5]);
    }
}
