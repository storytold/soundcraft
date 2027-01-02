//! Rule: tests never call the real plug-in hosts. Third-party ids are not created here
//! (create_plugin returns None under cfg(test)); a test that needs a hosted plug-in
//! adopts a fake under a clap:test.* id via MixEngine::adopt.

use super::*;
use crate::automation::{apply_gain, send_level};
use craft_audio::AudioBuffer;
use soundcraft_model::{AutomationMode, Insert, Mixer, SourceAudio, SourceId};
use std::sync::Arc;

fn synth_session(level_db: f32) -> Session {
    use soundcraft_midi::{Note, Sequence};
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 });
    let cid = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::midi(cid, "n", 0, 24_000, seq));
    let mut ins = Insert::new("subtractive_synth");
    ins.params.insert("level".into(), level_db);
    tr.instrument = Some(ins);
    s
}

/// A mono instrument renders in stereo and has one panner: in the middle it sounds as a stereo instrument track does, and
/// towards a side it moves there with both channels.
#[test]
fn the_pan_of_a_mono_instrument_track_places_its_sound() {
    let mut stereo = synth_session(-6.0);
    // (the synth's channels are alike, the panned ones are not)
    stereo.tracks[0].mixer.inserts[0] = Some(Insert::new("auto_pan"));
    let range = Range::new(0, 24_000);
    let level = |c: &[f32]| c.iter().map(|x| x * x).sum::<f32>().sqrt();
    let panned = |pan: f32| {
        let mut s = stereo.clone();
        s.tracks[0].format = ChannelFormat::Mono;
        s.tracks[0].mixer.pan = vec![pan];
        render_range(&s, range, 480)
    };
    let middle = render_range(&stereo, range, 480);
    assert_ne!(middle[0], middle[1]);
    assert_eq!(panned(0.0), middle);
    for (pan, side, other) in [(-1.0, 0, 1), (1.0, 1, 0)] {
        let out = panned(pan);
        assert!(level(&out[side]) > level(&middle[side]) && level(&out[other]) == 0.0, "all on one side at {pan}");
    }
}

#[test]
fn delay_line_change_keeps_buffers_and_history() {
    // #889: a latency change must not reallocate or zero the delay line in the callback (coming
    // back from zero is covered by `a_delay_line_back_from_zero_touches_no_more_than_its_new_length`).
    let mut d = DelayLine::default();
    d.set(480, 2);
    let ptrs: Vec<_> = d.bufs.iter().map(|b| b.as_ptr()).collect();
    let mut io = vec![(1..=480).map(|v| v as f32).collect::<Vec<f32>>(); 2];
    d.process(&mut io, 480);
    assert!(io.iter().all(|c| c.iter().all(|&x| x == 0.0)));
    // Shorter delay: the line keeps its storage and outputs what it already holds.
    d.set(240, 2);
    let after: Vec<_> = d.bufs.iter().map(|b| b.as_ptr()).collect();
    assert_eq!(ptrs, after, "delay line reallocated on a shorter delay");
    let mut io = vec![vec![0.0f32; 240]; 2];
    d.process(&mut io, 240);
    let want: Vec<f32> = (241..=480).map(|v| v as f32).collect();
    for c in &io {
        assert_eq!(c, &want, "held samples lost on a latency change");
    }
    // Back to the longer delay: still the same storage.
    d.set(480, 2);
    let after: Vec<_> = d.bufs.iter().map(|b| b.as_ptr()).collect();
    assert_eq!(ptrs, after, "delay line reallocated going back to its size");
}

#[test]
fn a_delay_line_back_from_zero_does_not_replay_old_audio() {
    // A track's compensation goes to zero while it monitors its input, and back after (#1754).
    let mut d = DelayLine::default();
    d.set(4, 1);
    let mut io = vec![vec![1.0f32; 8]];
    d.process(&mut io, 8);
    d.set(0, 1);
    let mut io = vec![vec![0.0f32; 8]];
    d.process(&mut io, 8);
    d.set(4, 1);
    let mut io = vec![vec![0.0f32; 8]];
    d.process(&mut io, 8);
    assert_eq!(io[0], vec![0.0; 8], "audio from before the bypass came back");
}

#[test]
fn a_delay_line_back_from_zero_touches_no_more_than_its_new_length() {
    // #889: coming back from zero must not zero the whole ring in the audio callback.
    let mut d = DelayLine::default();
    d.set(1000, 1);
    let mut io = vec![vec![1.0f32; 4096]];
    d.process(&mut io, 4096);
    d.set(0, 1);
    // A monitored input leaves nothing to play a second time.
    d.clear();
    let before = d.bufs.clone();
    d.set(4, 1);
    let touched = d.bufs[0].iter().zip(&before[0]).filter(|(a, b)| a != b).count();
    assert!(touched <= 4, "set() touched {touched} samples of the ring for a 4-sample delay");
    // It still starts from silence and then delays the new input.
    let mut io = vec![(1..=8).map(|v| v as f32).collect::<Vec<f32>>()];
    d.process(&mut io, 8);
    assert_eq!(io[0], vec![0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn note_off_at_the_clip_end_on_a_block_boundary_releases_the_note() {
    // The note ends with its 24,000-sample clip; 480-frame blocks put that
    // note-off at the first sample of the block after the clip.
    let mut s = synth_session(-6.0);
    if let Some(ins) = s.tracks[0].instrument.as_mut() {
        ins.params.insert("amp_release".into(), 20.0);
    }
    let out = render_range(&s, Range::new(0, 48_000), 480);
    let peak = |r: std::ops::Range<usize>| out[0].get(r).unwrap_or_default().iter().fold(0.0_f32, |p, x| p.max(x.abs()));
    assert!(peak(12_000..24_000) > 0.01, "the synth should sound");
    assert!(peak(30_000..48_000) < 1e-4, "the note must be released at the clip end");
}

#[test]
fn stored_instrument_params_reach_the_plugin() {
    // #152: a saved instrument level of -12 dB must render quieter than -6 dB.
    // RMS over the held part of the note, past any parameter smoothing.
    let rms = |db: f32| {
        let out = render_range(&synth_session(db), Range::new(0, 12_000), 512);
        let tail = out[0].get(6_000..).unwrap_or_default();
        (tail.iter().map(|x| x * x).sum::<f32>() / tail.len().max(1) as f32).sqrt()
    };
    let (loud, quiet) = (rms(-6.0), rms(-12.0));
    assert!(loud > 0.0, "the synth should sound");
    assert!((quiet / loud - 0.5).abs() < 0.05, "-12 dB vs -6 dB should halve the level: {quiet} / {loud}");
}

#[test]
fn instrument_automation_drives_the_instrument() {
    let quiet = render_range(&synth_session(-48.0), Range::new(0, 12_000), 512);
    let mut s = synth_session(-6.0);
    let tr = &mut s.tracks[0];
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: soundcraft_model::INSTRUMENT_AUTO_SLOT, param: "level".into() });
    lane.set_point(0, -48.0);
    tr.automation.push(lane);
    assert_eq!(render_range(&s, Range::new(0, 12_000), 512), quiet, "the lane overrides the stored -6 dB");
}

#[test]
fn automation_drives_a_parameter_the_session_holds_no_value_for() {
    // A hosted instrument made by `track.new` starts with an empty parameter map.
    let quiet = render_range(&synth_session(-48.0), Range::new(0, 12_000), 512);
    let mut s = synth_session(-6.0);
    let tr = &mut s.tracks[0];
    if let Some(ins) = tr.instrument.as_mut() {
        ins.params.clear();
    }
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: soundcraft_model::INSTRUMENT_AUTO_SLOT, param: "level".into() });
    lane.set_point(0, -48.0);
    tr.automation.push(lane);
    assert_eq!(render_range(&s, Range::new(0, 12_000), 512), quiet);
}

/// Built-in synth with an empty parameter map, the hosted-instrument case: values live on the
/// plugin until a lane takes them.
fn unstored_synth() -> Option<(super::strip::PluginSlot, Insert, Session, TrackId)> {
    let plugin = super::instances::create_plugin("subtractive_synth")?;
    let slot = super::strip::PluginSlot::test_instance("subtractive_synth".into(), 2, plugin);
    let ins = Insert::new("subtractive_synth");
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    Some((slot, ins, session, track))
}

fn level_lane(value: f32) -> soundcraft_model::AutomationLane {
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: soundcraft_model::INSTRUMENT_AUTO_SLOT, param: "level".into() });
    lane.set_point(0, value);
    lane
}

#[test]
fn a_new_unstored_lane_in_the_place_of_another_is_sent() {
    // The cache of lane values is per parameter: a different parameter whose value happens to
    // equal the previous one's must still reach the plugin.
    let Some((mut slot, ins, mut s, t)) = unstored_synth() else { return };
    let lane = |param: &str| {
        let mut l = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: soundcraft_model::INSTRUMENT_AUTO_SLOT, param: param.into() });
        l.set_point(0, -30.0);
        l
    };
    let tr = s.track_mut(t).unwrap();
    tr.automation = vec![lane("level")];
    super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    assert_eq!(slot.plugin.param("level"), Some(-30.0));
    let cutoff = slot.plugin.param("cutoff");
    tr.automation = vec![lane("cutoff")];
    super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    assert_ne!(slot.plugin.param("cutoff"), cutoff, "the cutoff lane reached the plugin");
}

#[test]
fn a_lane_on_another_parameter_is_not_the_old_hold() {
    // Holds are keyed by parameter, not by where the lane's string lives: a `cutoff` lane that
    // replaces a `level` lane gives `level` back and starts its own hold.
    let Some(plugin) = super::instances::create_plugin("subtractive_synth") else { return };
    let mut slot = super::strip::PluginSlot::test_instance("subtractive_synth".into(), 2, plugin);
    let ins = Insert::new("subtractive_synth");
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let lane = |param: &str, v: f32| {
        let mut l = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: soundcraft_model::INSTRUMENT_AUTO_SLOT, param: param.into() });
        l.set_point(0, v);
        l
    };
    let level = slot.plugin.param("level").unwrap();
    let cutoff = slot.plugin.param("cutoff").unwrap();
    let tr = s.track_mut(t).unwrap();
    tr.automation = vec![lane("level", -30.0)];
    super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    assert_eq!(slot.plugin.param("level"), Some(-30.0));
    tr.automation = vec![lane("cutoff", 300.0)];
    super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    assert_eq!(slot.plugin.param("level"), Some(level), "level is given back");
    assert_eq!(slot.plugin.param("cutoff"), Some(300.0), "cutoff follows its own lane");
    assert_ne!(cutoff, 300.0);
}

#[test]
fn an_unstored_lane_regains_control_after_an_editor_change() {
    let Some((mut slot, ins, mut session, track)) = unstored_synth() else { return };
    {
        let tr = session.track_mut(track).unwrap();
        tr.automation = vec![level_lane(-30.0)];
        super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    }
    assert_eq!(slot.plugin.param("level"), Some(-30.0));
    // The plug-in editor moves the parameter while the lane stays at -30.
    slot.plugin.set_param("level", -5.0);
    assert_eq!(slot.plugin.param("level"), Some(-5.0));
    let tr = session.track_mut(track).unwrap();
    super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    assert_eq!(slot.plugin.param("level"), Some(-30.0));
}

/// Rounds every write to an integer, keeps one value per parameter id, and counts
/// `set_param` calls. A write to the wrong parameter shows up in that parameter's value.
struct Rounding {
    inner: Box<dyn Plugin>,
    values: std::collections::BTreeMap<&'static str, f32>,
    sets: Arc<std::sync::atomic::AtomicUsize>,
}

impl Rounding {
    fn new(inner: Box<dyn Plugin>, sets: Arc<std::sync::atomic::AtomicUsize>) -> Self {
        let values = inner.info().params.iter().map(|p| (p.id, inner.param(p.id).unwrap_or(p.default))).collect();
        Rounding { inner, values, sets }
    }
}

impl Plugin for Rounding {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        let Some(value) = self.values.get_mut(id) else { return false };
        self.sets.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *value = v.round();
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.values.get(id).copied()
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
}

#[test]
fn a_rounding_plugin_is_written_once_while_the_lane_holds_and_an_editor_edit_retakes_it() {
    let Some(inner) = super::instances::create_plugin("eq_7band") else { return };
    let sets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rounding = Rounding::new(inner, Arc::clone(&sets));
    let others: Vec<_> = rounding.values.iter().filter(|(id, _)| **id != "mid_gain").map(|(id, v)| (*id, *v)).collect();
    assert!(!others.is_empty(), "the EQ has parameters the lane must leave alone");
    let mut slot = super::strip::PluginSlot::test_instance("eq_7band".into(), 1, Box::new(rounding));
    let ins = Insert::new("eq_7band");
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: 0, param: "mid_gain".into() });
    // 0.4 rounds to 0, so the value the plugin settles on is not the lane target.
    lane.set_point(0, 0.4);
    {
        let tr = session.track_mut(track).unwrap();
        tr.automation = vec![lane];
        for _ in 0..32 {
            super::strip::apply_params(&mut slot, &ins, tr, 0, 0);
        }
    }
    assert_eq!(sets.load(std::sync::atomic::Ordering::Relaxed), 1, "a constant lane writes once");
    assert_eq!(slot.plugin.param("mid_gain"), Some(0.0));
    assert_eq!(slot.holds.first().map(|h| h.settled), Some(0.0));
    assert_eq!(slot.holds.first().map(|h| h.last), Some(0.4));

    // The editor moves the parameter. The lane target is unchanged, so only the live value
    // differs from what the plugin settled on.
    assert!(slot.plugin.set_param("mid_gain", 3.2));
    assert_eq!(sets.load(std::sync::atomic::Ordering::Relaxed), 2);
    assert_eq!(slot.plugin.param("mid_gain"), Some(3.0));
    let tr = session.track_mut(track).unwrap();
    super::strip::apply_params(&mut slot, &ins, tr, 0, 0);
    assert_eq!(sets.load(std::sync::atomic::Ordering::Relaxed), 3, "the lane takes the parameter back");
    assert_eq!(slot.plugin.param("mid_gain"), Some(0.0));
    for _ in 0..16 {
        super::strip::apply_params(&mut slot, &ins, tr, 0, 0);
    }
    assert_eq!(sets.load(std::sync::atomic::Ordering::Relaxed), 3, "the retaken lane holds again");
    for (id, original) in others {
        assert_eq!(slot.plugin.param(id), Some(original), "{id} was not under automation");
    }
}

#[test]
fn removing_an_unstored_lane_restores_the_plugin_value() {
    let Some((mut slot, ins, mut session, track)) = unstored_synth() else { return };
    let original = slot.plugin.param("level");
    {
        let tr = session.track_mut(track).unwrap();
        tr.automation = vec![level_lane(-30.0)];
        super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    }
    assert_eq!(slot.plugin.param("level"), Some(-30.0));
    let tr = session.track_mut(track).unwrap();
    tr.automation.clear();
    super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    assert_eq!(slot.plugin.param("level"), original);
    assert!(slot.holds.is_empty());
}

#[test]
fn an_unstored_lane_restores_when_reading_stops_and_again_after_reenable() {
    let Some((mut slot, ins, mut session, track)) = unstored_synth() else { return };
    let original = slot.plugin.param("level");
    {
        let tr = session.track_mut(track).unwrap();
        tr.automation = vec![level_lane(-30.0)];
        super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    }
    assert_eq!(slot.plugin.param("level"), Some(-30.0));
    {
        let tr = session.track_mut(track).unwrap();
        tr.mixer.automation_mode = AutomationMode::Off;
        super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    }
    assert_eq!(slot.plugin.param("level"), original, "stopping read restores the pre-lane value");
    {
        let tr = session.track_mut(track).unwrap();
        tr.mixer.automation_mode = AutomationMode::Read;
        super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    }
    assert_eq!(slot.plugin.param("level"), Some(-30.0), "the lane takes the parameter again");
    {
        let tr = session.track_mut(track).unwrap();
        tr.mixer.automation_mode = AutomationMode::Off;
        super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    }
    assert_eq!(slot.plugin.param("level"), original, "a second stop restores again");
}

/// Lanes on these synth parameters, all unstored (the insert stores none), each at `value`.
fn synth_lanes(ids: &[&str], value: f32) -> Vec<soundcraft_model::AutomationLane> {
    ids.iter()
        .map(|id| {
            let mut l =
                soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: soundcraft_model::INSTRUMENT_AUTO_SLOT, param: (*id).into() });
            l.set_point(0, value);
            l
        })
        .collect()
}

#[test]
fn unstored_holds_never_grow_on_the_audio_thread() {
    // Every parameter of the synth under automation at once, more than any small fixed reserve,
    // then lanes switched, removed and added back: the holds keep the storage the slot was made with.
    let Some((mut slot, ins, mut session, track)) = unstored_synth() else { return };
    let ids: Vec<&str> = slot.plugin.info().params.iter().map(|p| p.id).collect();
    assert!(ids.len() > 8, "the test needs more parameters than a small fixed reserve");
    let cap = slot.holds.capacity();
    assert!(cap >= ids.len(), "a new slot reserves a hold for every parameter");
    let ptr = slot.holds.as_ptr();
    let (first, second) = ids.split_at(ids.len() / 2);
    let steps: [Vec<&str>; 6] = [ids.clone(), first.to_vec(), second.to_vec(), Vec::new(), ids.clone(), ids.iter().rev().copied().collect()];
    for (n, step) in steps.iter().enumerate() {
        for _ in 0..3 {
            let tr = session.track_mut(track).unwrap();
            tr.automation = synth_lanes(step, 0.0);
            super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
        }
        assert_eq!(slot.holds.len(), step.len(), "step {n}: one hold per driven parameter");
        assert_eq!(slot.holds.capacity(), cap, "step {n}: holds grew on the audio thread");
        assert_eq!(slot.holds.as_ptr(), ptr, "step {n}: holds reallocated on the audio thread");
    }
    assert_eq!(slot.plugin.param("level"), Some(0.0));
}

#[test]
fn a_full_hold_store_leaves_a_further_lane_undriven_without_allocating() {
    // The overflow policy, should a slot ever have fewer holds reserved than lanes: the extra lane
    // is not driven, and the plugin keeps its own value.
    let Some((mut slot, ins, mut session, track)) = unstored_synth() else { return };
    slot.holds = Vec::with_capacity(1);
    let cap = slot.holds.capacity();
    let ptr = slot.holds.as_ptr();
    let cutoff = slot.plugin.param("cutoff");
    let tr = session.track_mut(track).unwrap();
    tr.automation = synth_lanes(&["level", "cutoff"], -30.0);
    super::strip::apply_params(&mut slot, &ins, tr, INSTRUMENT_SLOT, 0);
    assert_eq!(slot.holds.len(), cap);
    assert_eq!(slot.holds.as_ptr(), ptr, "a full hold store reallocated");
    let driven = [slot.plugin.param("level") == Some(-30.0), slot.plugin.param("cutoff") != cutoff];
    assert_eq!(driven.iter().filter(|d| **d).count(), cap, "only the lanes with a hold are driven");
}

#[test]
fn insert_slot_a_automation_does_not_drive_the_instrument() {
    let mut s = synth_session(-6.0);
    let reference = render_range(&s, Range::new(0, 12_000), 512);
    let tr = &mut s.tracks[0];
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: 0, param: "level".into() });
    lane.set_point(0, -48.0);
    tr.automation.push(lane);
    assert_eq!(render_range(&s, Range::new(0, 12_000), 512), reference);
}

fn session_with_dc(level: f32, frames: usize) -> (Session, TrackId) {
    let mut s = Session::default();
    let t = add_dc_track(&mut s, level, frames);
    (s, t)
}

fn add_dc_track(s: &mut Session, level: f32, frames: usize) -> TrackId {
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; frames]] };
    s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(buf)));
    let id = s.new_clip_id();
    if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
        pl.clips.push(Clip::audio(id, "dc", SourceId(900), 0, 0, frames as i64));
    }
    t
}

/// Per track: the solo mutes it ([`solo_mutes`]).
fn shaded(s: &Session) -> Vec<bool> {
    s.tracks.iter().map(|t| solo_mutes(s, t)).collect()
}

#[test]
fn soloing_a_vca_solos_its_members() {
    let (mut s, member) = session_with_dc(0.5, 4800);
    // Quieter than the member, so the render tells which of the two sounds.
    let other = add_dc_track(&mut s, 0.5, 4800);
    s.track_mut(other).unwrap().mixer.volume_db = -6.0;
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, Some("VCA"));
    s.track_mut(member).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(other).unwrap().mixer.mute = true;
    let only_member = render_range(&s, Range::new(0, 4800), 512);
    assert!(only_member[0][2000].abs() > 0.1, "the member should sound");
    s.track_mut(other).unwrap().mixer.mute = false;
    s.track_mut(vca).unwrap().mixer.solo = true;
    assert_eq!(render_range(&s, Range::new(0, 4800), 512), only_member);
    assert_eq!(shaded(&s), [false, true, false], "member, other, VCA");
    // A soloed member leaves its VCA unshaded.
    s.track_mut(vca).unwrap().mixer.solo = false;
    s.track_mut(member).unwrap().mixer.solo = true;
    assert_eq!(shaded(&s), [false, true, false], "member soloed: member, other, VCA");
}

#[test]
fn soloing_an_empty_vca_mutes_nothing() {
    let (mut s, _) = session_with_dc(0.5, 4800);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, Some("VCA"));
    let all = render_range(&s, Range::new(0, 4800), 512);
    s.track_mut(vca).unwrap().mixer.solo = true;
    assert_eq!(render_range(&s, Range::new(0, 4800), 512), all);
    assert_eq!(shaded(&s), [false, false], "track, VCA");
}

#[test]
fn an_inactive_vca_leaves_its_members_alone() {
    let (mut s, member) = session_with_dc(0.5, 4800);
    let alone = render_range(&s, Range::new(0, 4800), 512);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, Some("VCA"));
    s.track_mut(member).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(vca).unwrap().inactive = true;
    for (db, mute) in [(-12.0, false), (0.0, true)] {
        let vca = s.track_mut(vca).unwrap();
        (vca.mixer.volume_db, vca.mixer.mute) = (db, mute);
        assert_eq!(render_range(&s, Range::new(0, 4800), 512), alone, "the VCA at {db} dB, muted: {mute}");
    }
}

/// A member of a VCA that is not soloed itself, reaching an aux through its output or through a send, next to a
/// track the solo mutes. Tracks: member, other, aux, VCA. The solo goes on the member, or on its VCA.
fn member_through_aux(by_send: bool, solo_vca: bool) -> Session {
    let (mut s, member) = session_with_dc(0.5, 4800);
    add_dc_track(&mut s, 0.5, 4800);
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, Some("VCA"));
    let tr = s.track_mut(member).unwrap();
    tr.mixer.vca = Some(vca.0);
    if by_send {
        tr.mixer.output = Route::None;
        let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
        send.level_db = 0.0; // a new send sits at -144 dB
        tr.mixer.sends[0] = Some(send);
    } else {
        tr.mixer.output = Route::Bus(bus);
    }
    if solo_vca {
        s.track_mut(vca).unwrap().mixer.solo = true;
    } else {
        s.track_mut(member).unwrap().mixer.solo = true;
    }
    s
}

#[test]
fn a_soloed_vcas_member_feeds_its_aux_through_the_output() {
    let (vca, own) = (member_through_aux(false, true), member_through_aux(false, false));
    let out = render_range(&vca, Range::new(0, 4800), 512);
    assert!(out[0][2000].abs() > 0.1, "the aux carries the member: {}", out[0][2000]);
    // Soloing the VCA sounds as soloing the member itself.
    assert_eq!(out, render_range(&own, Range::new(0, 4800), 512));
    assert_eq!(shaded(&vca), [false, true, false, false], "member, other, aux, VCA");
    assert_eq!(shaded(&own), shaded(&vca));
}

#[test]
fn a_soloed_vcas_member_feeds_its_send_return() {
    let (vca, own) = (member_through_aux(true, true), member_through_aux(true, false));
    let out = render_range(&vca, Range::new(0, 4800), 512);
    assert!(out[0][2000].abs() > 0.1, "the send return carries the member: {}", out[0][2000]);
    assert_eq!(out, render_range(&own, Range::new(0, 4800), 512));
    assert_eq!(shaded(&vca), [false, true, false, false], "member, other, aux, VCA");
    assert_eq!(shaded(&own), shaded(&vca));
}

#[test]
fn an_inactive_track_does_not_solo_its_aux() {
    // An inactive track plays nothing, so it is no solo source for an aux, whether soloed itself or through its VCA.
    // `other` keeps the solo on.
    for solo_vca in [false, true] {
        let mut s = member_through_aux(false, solo_vca);
        s.tracks[1].mixer.solo = true;
        s.tracks[0].inactive = true;
        assert_eq!(shaded(&s), [false, false, true, false], "solo_vca {solo_vca}: member, other, aux, VCA");
    }
}

/// A basic folder has no audio path: it gets no strip, so even a generator left in its inserts
/// (as a session file may hold) stays silent, and its members play through their own outputs
/// exactly as before.
#[test]
fn a_basic_folder_renders_nothing_and_leaves_its_members_alone() {
    let (mut s, member) = session_with_dc(0.5, 4800);
    let alone = render_range(&s, Range::new(0, 4800), 512);
    let folder = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, None);
    s.track_mut(member).unwrap().folder = Some(folder);
    let mut tone = Insert::new("signal_generator");
    tone.params.insert("freq".into(), 440.0);
    s.track_mut(folder).unwrap().mixer.inserts[0] = Some(tone);
    assert_eq!(render_range(&s, Range::new(0, 4800), 512), alone);
}

/// A basic folder gets no strip at all: no buffer, no meter and no plug-in instance for an
/// insert a session file left on it, hosted or built in.
#[test]
fn a_basic_folder_gets_no_strip_or_plugin_instances() {
    let (mut s, member) = session_with_dc(0.5, 4800);
    let folder = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, None);
    s.track_mut(member).unwrap().folder = Some(folder);
    let inserts = &mut s.track_mut(folder).unwrap().mixer.inserts;
    inserts[0] = Some(Insert::new("signal_generator"));
    inserts[1] = Some(Insert::new("clap:test.fake"));
    assert!(instance_specs(&s).iter().all(|spec| spec.track != folder), "no hosted instance is prepared for it");
    let mut eng = MixEngine::new(48_000.0, 512);
    render_block(&mut eng, &s, 0);
    assert!(eng.strips.contains_key(&member));
    assert!(!eng.strips.contains_key(&folder) && !eng.meters.contains_key(&folder));
}

/// Soloing or muting a basic folder changes nothing: it is no solo source, so its members and
/// every other track play on as before.
#[test]
fn a_soloed_or_muted_basic_folder_leaves_playback_unchanged() {
    let (mut s, member) = session_with_dc(0.5, 4800);
    add_dc_track(&mut s, 0.25, 4800);
    let before = render_range(&s, Range::new(0, 4800), 512);
    let folder = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, None);
    s.track_mut(member).unwrap().folder = Some(folder);
    let flags = &mut s.track_mut(folder).unwrap().mixer;
    flags.solo = true;
    flags.mute = true;
    assert!(!routing::any_solo(&s));
    assert!(s.tracks.iter().all(|t| !solo_mutes(&s, t)));
    assert_eq!(render_range(&s, Range::new(0, 4800), 512), before);
}

#[test]
fn mono_center_pan_is_minus_3db() {
    let (s, _) = session_with_dc(0.5, 4800);
    let out = render_range(&s, Range::new(0, 4800), 512);
    let expect = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    assert!((out[0][1000] - expect).abs() < 1e-3, "{}", out[0][1000]);
    assert!((out[1][1000] - expect).abs() < 1e-3);
}

#[test]
fn fader_mute_and_solo() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.track_mut(t).unwrap().mixer.volume_db = -6.0;
    let out = render_range(&s, Range::new(0, 4800), 512);
    let expect = 0.5 * std::f32::consts::FRAC_1_SQRT_2 * db_to_gain(-6.0);
    assert!((out[0][2000] - expect).abs() < 1e-3);
    s.track_mut(t).unwrap().mixer.mute = true;
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert!(out[0][2000].abs() < 1e-6);
    // Soloing another track mutes this one.
    s.track_mut(t).unwrap().mixer.mute = false;
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(other).unwrap().mixer.solo = true;
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert!(out[0][2000].abs() < 1e-6);
}

#[test]
fn hard_pans() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.track_mut(t).unwrap().mixer.pan = vec![-1.0];
    let out = render_range(&s, Range::new(0, 4800), 256);
    assert!(out[0][100] > 0.49 && out[1][100].abs() < 1e-4);
}

#[test]
fn a_stretched_clip_before_its_source_start_reads_from_the_first_sample() {
    // A clip that extends before its source (a negative offset) plays silence there. When it
    // is stretched, the read position passes through [-1, 0), which must interpolate from
    // that silence towards sample 0 of the file -- not towards sample 1.
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![1.0, 0.5, 0.25, 0.125]] };
    s.pool.insert(SourceId(901), Arc::new(SourceAudio::new(buf)));
    let id = s.new_clip_id();
    let mut c = Clip::audio(id, "late", SourceId(901), -1, 0, 4);
    c.stretch = 2.0;
    if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
        pl.clips.push(c);
    }
    let out = render_clips(&s, t, Range::new(0, 4));
    // rel 0 -> source -1.0: silence; rel 1 -> source -0.5: halfway from silence to sample 0;
    // rel 2 -> source 0.0: sample 0; rel 3 -> source 0.5: halfway to sample 1.
    let want = [0.0, 0.5, 1.0, 0.75];
    for (i, w) in want.iter().enumerate() {
        assert!((out[0][i] - w).abs() < 1e-6, "frame {i}: {} vs {w}", out[0][i]);
    }
}

#[test]
fn fade_curvature_reaches_the_rendered_audio() {
    for fade_in in [true, false] {
        for curvature in [-0.5, 0.0, 0.5] {
            let (mut s, t) = session_with_dc(1.0, 8192);
            s.track_mut(t).unwrap().mixer.pan = vec![-1.0];
            let fade = soundcraft_model::Fade { len: 8192, shape: soundcraft_model::FadeShape::SCurve, curvature };
            let c = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0];
            if fade_in {
                c.fade_in = fade;
            } else {
                c.fade_out = fade;
            }
            let out = render_range(&s, Range::new(0, 8192), 512);
            let expected = if curvature < 0.0 {
                0.2
            } else if curvature > 0.0 {
                0.8
            } else {
                0.5
            };
            assert!((out[0][4096] - expected).abs() < 1e-5, "{fade_in}, {curvature}: {} vs {expected}", out[0][4096]);
            assert!(out[1][4096].abs() < 1e-6);
            assert!(out[0][if fade_in { 0 } else { 8191 }].abs() < 1e-4);
        }
    }
}

#[test]
fn pan_automation_does_not_depend_on_the_block_size() {
    // Bounces render in 1024-frame blocks, playback in whatever its callback asks for (#244).
    let (mut s, t) = session_with_dc(0.5, 4800);
    {
        let l = s.track_mut(t).unwrap().lane_mut(&AutoParam::Pan(0));
        l.set_point(0, -1.0);
        l.set_point(480, 1.0);
    }
    let bounce = render_range(&s, Range::new(0, 4800), 1024);
    assert!(bounce[0][600].abs() < 1e-4 && bounce[1][600] > 0.49, "{} {}", bounce[0][600], bounce[1][600]);
    for block in [512, 100, 37] {
        assert_eq!(render_range(&s, Range::new(0, 4800), block), bounce, "block {block}");
    }
}

#[test]
fn fades_and_clip_gain_apply() {
    let (mut s, t) = session_with_dc(1.0, 48_000);
    {
        let c = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0];
        c.fade_in = soundcraft_model::Fade { len: 1000, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
        c.gain_db = -6.0;
    }
    let out = render_range(&s, Range::new(0, 2000), 512);
    let g = std::f32::consts::FRAC_1_SQRT_2 * db_to_gain(-6.0);
    assert!(out[0][0].abs() < 1e-3);
    assert!((out[0][500] - 0.5 * g).abs() < 0.02, "{}", out[0][500]);
    assert!((out[0][1500] - g).abs() < 1e-3);
}

#[test]
fn fades_shorter_than_a_gain_step_keep_their_length() {
    let (mut s, t) = session_with_dc(1.0, 48_000);
    {
        let c = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0];
        c.fade_in = soundcraft_model::Fade { len: 5, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
        c.fade_out = soundcraft_model::Fade { len: 5, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
    }
    let out = render_range(&s, Range::new(0, 48_000), 512);
    // The steady level is the clip's own full gain; the fades are checked against it.
    let g = out[0][24_000];
    assert!((g - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3, "{g}");
    for (k, v) in out[0][..=5].iter().enumerate() {
        let want = k as f32 / 5.0 * g;
        assert!((v - want).abs() < 1e-4, "fade-in sample {k}: {v} vs {want}");
    }
    assert!((out[0][6] - g).abs() < 1e-4, "{}", out[0][6]);
    assert!((out[0][47_994] - g).abs() < 1e-4, "{}", out[0][47_994]);
    for k in 0..5 {
        let want = (5 - k) as f32 / 5.0 * g;
        assert!((out[0][47_995 + k] - want).abs() < 1e-4, "fade-out sample {k}: {} vs {want}", out[0][47_995 + k]);
    }
}

#[test]
fn short_fades_and_close_gain_points_play_as_drawn() {
    use soundcraft_model::{Fade, FadeShape};
    let fades = FadeShape::ALL.into_iter().flat_map(|shape| {
        [(0, 0.0), (10, 0.0), (100, 0.0), (100, 0.5), (480, 0.0)].map(|(len, curvature)| (Fade { len, shape, curvature }, Vec::new()))
    });
    let dip = |at: i64, width: i64| vec![(at, 0.0), (at + width / 2, -40.0), (at + width, 0.0)];
    let points = [dip(1003, 8), dip(1003, 32), dip(1003, 300), vec![(1003, -6.0), (1003, -20.0), (4000, -3.0)], vec![(4800, -1.0), (0, 0.0)]];
    for (fade, points) in fades.chain(points.map(|p| (Fade { len: 20, ..Fade::default() }, p))) {
        let (mut s, t) = session_with_dc(1.0, 4800);
        let c = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0];
        (c.fade_in, c.fade_out, c.gain_env) = (fade, fade, points);
        let clip = c.clone();
        for block in [1024, 512, 100, 37] {
            let out = render_range(&s, Range::new(0, 4800), block);
            for (k, v) in out[0].iter().enumerate() {
                let drawn = clip.gain_at(k as i64) * std::f32::consts::FRAC_1_SQRT_2;
                assert!((v - drawn).abs() < 2e-3, "{fade:?} {:?}, block {block}, sample {k}: {v} instead of {drawn}", clip.gain_env);
            }
        }
    }
}

#[test]
fn bent_fades_play_as_drawn_at_every_length() {
    use soundcraft_model::{Fade, FadeShape};
    let (mut s, t) = session_with_dc(1.0, 48_000);
    for shape in FadeShape::ALL {
        for (len, curvature) in [(600, 0.3), (2400, 1.0), (2400, -1.0), (2400, 0.6), (9000, 1.0), (9000, -1.0), (24_000, 1.0)] {
            let fade = Fade { len, shape, curvature };
            let c = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0];
            (c.fade_in, c.fade_out) = (fade, fade);
            let clip = c.clone();
            for block in [512, 100] {
                let out = render_range(&s, Range::new(0, 48_000), block);
                let off =
                    out[0].iter().enumerate().map(|(k, v)| (v - clip.gain_at(k as i64) * std::f32::consts::FRAC_1_SQRT_2).abs()).fold(0.0, f32::max);
                assert!(off < 7e-3, "{fade:?}, block {block}: up to {off} off the curve");
            }
        }
    }
}

#[test]
fn sends_feed_aux_via_bus() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.output = Route::None;
        let mut snd = soundcraft_model::SendSlot::new(Route::Bus(bus));
        snd.level_db = 0.0;
        tr.mixer.sends[0] = Some(snd);
    }
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert!(out[0][1000] > 0.1, "aux should carry the send: {}", out[0][1000]);
}

#[test]
fn send_level_automation_is_capped_at_the_fader_top() {
    // #884: a send lane point past +12 dB (pushed without `set_point`'s clamp) reads as +12.
    let (mut s, t) = session_with_dc(0.5, 4800);
    let tr = s.track_mut(t).unwrap();
    tr.lane_mut(&AutoParam::SendLevel(0)).points.push(soundcraft_model::AutomationPoint { at: 0, value: 500.0 });
    assert_eq!(send_level(s.track(t).unwrap(), 0, 0.0, 100), SEND_LEVEL_MAX_DB);
}

#[test]
fn a_block_that_reaches_a_breakpoint_at_the_last_timestamp_ends() {
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Volume);
    lane.points = [(i64::MAX, -6.0), (i64::MAX, 0.0)].iter().map(|&(at, value)| soundcraft_model::AutomationPoint { at, value }).collect();
    let mut buf = vec![vec![1.0; 8]];
    apply_gain(&[Level::Lane(&lane, 0.0)], (i64::MAX - 5).into(), 8, f32::INFINITY, &mut buf);
    let gain = db_to_gain(-6.0);
    assert!(buf[0].iter().all(|x| (x - gain).abs() < 1e-5), "{:?}", buf[0]);
}

#[test]
fn a_send_held_silent_by_breakpoints_is_left_out_like_one_without_automation() {
    for at in [vec![0], vec![0, 100, 200]] {
        let (mut s, t) = session_with_dc(0.5, 4800);
        let bus = s.add_bus("Verb", ChannelFormat::Stereo);
        let tr = s.track_mut(t).unwrap();
        tr.mixer.sends[0] = Some(soundcraft_model::SendSlot::new(Route::Bus(bus)));
        tr.lane_mut(&AutoParam::SendLevel(0)).points =
            at.iter().map(|&at| soundcraft_model::AutomationPoint { at, value: soundcraft_dsp::MIN_DB }).collect();
        let mut mixer = MixEngine::new(48_000.0, 512);
        render_block(&mut mixer, &s, 0);
        assert_eq!(mixer.busses[&bus].age, send_automation::SignalAge::Empty, "breakpoints at {at:?}");
    }
}

#[test]
fn a_send_below_the_silent_floor_all_block_is_left_out_though_its_breakpoints_differ() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.sends[0] = Some(soundcraft_model::SendSlot::new(Route::Bus(bus)));
    tr.lane_mut(&AutoParam::SendLevel(0)).points = [(100, soundcraft_dsp::MIN_DB - 6.0), (200, soundcraft_dsp::MIN_DB - 56.0)]
        .iter()
        .map(|&(at, value)| soundcraft_model::AutomationPoint { at, value })
        .collect();
    let mut mixer = MixEngine::new(48_000.0, 512);
    render_block(&mut mixer, &s, 0);
    assert_eq!(mixer.busses[&bus].age, send_automation::SignalAge::Empty);
}

#[test]
fn render_bus_is_the_bus_not_the_main_mix() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let stem = s.add_bus("Stem", ChannelFormat::Stereo);
    let empty = s.add_bus("Empty", ChannelFormat::Stereo);
    s.track_mut(t).unwrap().mixer.output = Route::Bus(stem);
    let main = render_range(&s, Range::new(0, 4800), 512);
    let bus = render_bus(&s, stem, Range::new(0, 4800), 512);
    let silent = render_bus(&s, empty, Range::new(0, 4800), 512);
    assert!(main[0][1000].abs() < 1e-4, "main should not carry a track routed to the bus: {}", main[0][1000]);
    assert!(bus[0][1000].abs() > 0.1, "bus should carry the track: {}", bus[0][1000]);
    assert!(silent.iter().all(|c| c.iter().all(|x| x.abs() < 1e-6)));
}

#[test]
fn volume_automation_ramps() {
    let (mut s, t) = session_with_dc(0.5, 48_000);
    {
        let tr = s.track_mut(t).unwrap();
        let l = tr.lane_mut(&AutoParam::Volume);
        l.set_point(0, 0.0);
        l.set_point(24_000, -144.0);
    }
    let out = render_range(&s, Range::new(0, 48_000), 512);
    assert!(out[0][100] > 0.3);
    assert!(out[0][30_000].abs() < 1e-4);
}

#[test]
fn master_volume_breakpoint_does_not_ramp_the_previous_block() {
    for block in [1, 2, 37, 512, 1024] {
        let start = 37;
        let boundary = start + block as i64;
        let end = boundary + block as i64;
        let (mut s, t) = session_with_dc(0.5, end as usize);
        s.track_mut(t).unwrap().mixer.pan = vec![-1.0];
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let lane = s.track_mut(master).unwrap().lane_mut(&AutoParam::Volume);
        lane.set_point(start, 0.0);
        lane.set_point(boundary - 1, 0.0);
        lane.set_point(boundary, -60.0);
        lane.set_point(end - 1, -60.0);

        let mut mixer = MixEngine::new(48_000.0, block);
        let mut out = vec![vec![0.0; block]; 2];
        for (pos, expected) in [(start, 0.5), (boundary, 0.0005)] {
            mixer.render(&s, pos, block, &mut out);
            for (i, &sample) in out[0].iter().enumerate() {
                assert!((sample - expected).abs() < 1e-6, "block {block}, position {pos}, sample {i}: {sample} vs {expected}");
            }
        }
    }
}

#[test]
fn master_volume_ramp_reaches_the_last_sample_of_the_block() {
    for block in [2, 37, 512, 1024] {
        let start = 37;
        let end = start + block as i64;
        let (mut s, t) = session_with_dc(0.5, end as usize);
        s.track_mut(t).unwrap().mixer.pan = vec![-1.0];
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let lane = s.track_mut(master).unwrap().lane_mut(&AutoParam::Volume);
        lane.set_point(start, 0.0);
        lane.set_point(end - 1, -12.0);

        let out = render_range(&s, Range::new(start, end), block);
        assert_eq!(out[0].len(), block);
        assert!((out[0][0] - 0.5).abs() < 1e-6);
        let expected = 0.5 * db_to_gain(-12.0);
        assert!((out[0][block - 1] - expected).abs() < 1e-6, "block {block}: {} vs {expected}", out[0][block - 1]);
    }
}

#[test]
fn inserts_process_and_survive_unknown_plugins() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("does-not-exist"));
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert!(out[0][100] > 0.3);
    let id = soundcraft_dsp::plugins().iter().find(|p| p.id.contains("gain")).map(|p| p.id).unwrap_or("gain");
    let mut ins = Insert::new(id);
    ins.params.insert("gain".into(), -6.0);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    let _ = render_range(&s, Range::new(0, 4800), 512);
}

/// A built-in gain behind a third-party id, with a log of parameter sets.
struct Stateful {
    inner: Box<dyn Plugin>,
    blob: Vec<u8>,
    sets: Arc<std::sync::atomic::AtomicUsize>,
}

impl Plugin for Stateful {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.sets.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn state_reader(&mut self) -> Option<Box<dyn soundcraft_dsp::PluginStateReader>> {
        let blob = self.blob.clone();
        Some(Box::new(move || Some(blob.clone())))
    }
}

struct Clock {
    inner: Box<dyn Plugin>,
    seen: Arc<std::sync::Mutex<Vec<Transport>>>,
}

impl Plugin for Clock {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn set_transport(&mut self, t: &Transport) {
        self.seen.lock().unwrap().push(*t);
    }
}

#[test]
fn plugins_get_the_session_transport() {
    let (mut s, t) = session_with_dc(0.5, 48_000 * 4);
    s.tempo.set_tempo(0, 90.0).unwrap();
    s.tempo.set_meter(0, 3, 4).unwrap();
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.clock"));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let clock = Clock { inner: soundcraft_dsp::create("gain").unwrap(), seen: Arc::clone(&seen) };
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance { track: t, slot: 0, id: "clap:test.clock".into(), ch: 1, plugin: Box::new(clock), values: None }]);
    render_block(&mut eng, &s, 96_000);
    eng.monitor_only = true;
    render_block(&mut eng, &s, 96_000);
    let seen = seen.lock().unwrap();
    let t0 = seen[0];
    assert!(t0.playing && !t0.recording);
    assert_eq!((t0.tempo, t0.numerator, t0.denominator, t0.samples, t0.bar), (90.0, 3, 4, 96_000, 1));
    assert!((t0.seconds - 2.0).abs() < 1e-9 && (t0.quarters - 3.0).abs() < 1e-9 && (t0.bar_start - 3.0).abs() < 1e-9);
    assert!(!seen[1].playing);
}

struct Ears {
    inner: Box<dyn Plugin>,
    heard: Arc<std::sync::Mutex<Vec<(usize, [u8; 3])>>>,
}

impl Plugin for Ears {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        self.heard.lock().unwrap().push((offset, msg));
    }
}

/// An instrument that writes down, in call order, the notes and MIDI messages it gets.
struct Order {
    inner: Box<dyn Plugin>,
    seen: Arc<std::sync::Mutex<Vec<(usize, String)>>>,
}

impl Plugin for Order {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn note_on(&mut self, offset: usize, note: u8, _: u8) {
        self.seen.lock().unwrap().push((offset, format!("on {note}")));
    }
    fn note_off(&mut self, offset: usize, note: u8) {
        self.seen.lock().unwrap().push((offset, format!("off {note}")));
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        self.seen.lock().unwrap().push((offset, format!("midi {:02X} {}", msg[0], msg[1])));
    }
    fn sysex(&mut self, offset: usize, message: &mut dyn Iterator<Item = &[u8]>) {
        self.seen.lock().unwrap().push((offset, format!("sysex {:02X?}", message.collect::<Vec<_>>().concat())));
    }
}

/// What the instrument gets, in call order with its offset, for the block starting at `start` of
/// the clips (all on one instrument track, each from sample 0, 48 000 samples long).
fn heard_in_block(seqs: Vec<soundcraft_midi::Sequence>, start: i64) -> Vec<(usize, String)> {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.order"));
    for seq in seqs {
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 48_000, seq));
    }
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let order = Order { inner: soundcraft_dsp::create("gain").unwrap(), seen: Arc::clone(&seen) };
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance { track: t, slot: INSTRUMENT_SLOT, id: "clap:test.order".into(), ch: 2, plugin: Box::new(order), values: None }]);
    render_block(&mut eng, &s, start);
    let heard = seen.lock().unwrap();
    heard.clone()
}

fn packet(tick: i64, status: u8, data: &[u8]) -> soundcraft_midi::SysExEvent {
    soundcraft_midi::SysExEvent { tick, status, data: data.to_vec() }
}

/// SysEx comes after the note-offs of its sample, and before the controllers, which it can reset, and the note-ons.
#[test]
fn sysex_plays_between_the_note_offs_and_the_controllers_of_its_sample() {
    let note = |pitch, start| soundcraft_midi::Note { pitch, velocity: 90, release_velocity: 64, channel: 0, start, length: 480 };
    let seq = soundcraft_midi::Sequence {
        notes: vec![note(60, 480), note(62, 960)],
        ctrls: vec![soundcraft_midi::CtrlEvent { tick: 960, channel: 0, kind: CtrlKind::Cc(7), value: 80 }],
        sysex: vec![packet(960, 0xF0, &[0x7E, 0x7F, 0x09, 0x01, 0xF7])],
    };
    assert_eq!(heard_at_tick_960(seq), ["off 60", "sysex [F0, 7E, 7F, 09, 01, F7]", "midi B0 7", "on 62"]);
}

/// A message in several packets is one message, where its last packet is. One without an end, one whose start was trimmed
/// off and an F7 packet that belongs to no message are not sent.
#[test]
fn sysex_in_packets_plays_as_one_message() {
    let split = vec![packet(100, 0xF0, &[0x43]), packet(960, 0xF7, &[0x10]), packet(962, 0xF7, &[0x4C, 0xF7]), packet(963, 0xF7, &[0xF8])];
    let unfinished = vec![packet(960, 0xF0, &[1]), packet(961, 0xF0, &[2, 0xF7]), packet(-1, 0xF0, &[3]), packet(964, 0xF7, &[4, 0xF7])];
    let sysex = |sysex| soundcraft_midi::Sequence { sysex, ..Default::default() };
    let heard = heard_in_block(vec![sysex(split), sysex(unfinished)], 23_808);
    let heard: Vec<_> = heard.into_iter().filter(|(_, what)| what.starts_with("sysex")).collect();
    assert_eq!(heard, [(192 + 50, "sysex [F0, 43, 10, 4C, F7]".to_string()), (192 + 25, "sysex [F0, 02, F7]".to_string())]);
}

/// What the instrument gets, in order, for the sample at tick 960 (sample 24 000) of a clip.
fn heard_at_tick_960(seq: soundcraft_midi::Sequence) -> Vec<String> {
    // The block starts at sample 23 808, so tick 960 is 192 samples in.
    let heard = heard_in_block(vec![seq], 23_808);
    heard.into_iter().filter(|(offset, _)| *offset == 192).map(|(_, what)| what).collect()
}

fn index_of(heard: &[String], what: &str) -> usize {
    heard.iter().position(|h| h == what).unwrap_or_else(|| panic!("{what:?} not heard in {heard:?}"))
}

#[test]
fn bank_and_program_on_a_notes_tick_reach_the_instrument_before_the_note() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 960, length: 240 });
    for (kind, value) in [(CtrlKind::Cc(0), 127), (CtrlKind::Cc(32), 0), (CtrlKind::Program, 24)] {
        seq.ctrls.push(CtrlEvent { tick: 960, channel: 0, kind, value });
    }
    let heard = heard_at_tick_960(seq);
    let note = index_of(&heard, "on 60");
    assert!(["midi B0 0", "midi B0 32", "midi C0 24"].iter().all(|m| index_of(&heard, m) < note), "{heard:?}");
}

#[test]
fn a_pedal_down_on_the_tick_of_a_note_off_does_not_sustain_that_note() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 });
    seq.ctrls.push(CtrlEvent { tick: 960, channel: 0, kind: CtrlKind::Cc(64), value: 127 });
    let heard = heard_at_tick_960(seq);
    assert!(index_of(&heard, "off 60") < index_of(&heard, "midi B0 64"), "{heard:?}");
}

#[test]
fn a_note_off_and_a_note_on_of_one_pitch_on_one_tick_release_before_they_strike() {
    use soundcraft_midi::{Note, Sequence};
    let mut seq = Sequence::default();
    // The note that starts is listed first, so list order alone would strike it before the release.
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 960, length: 240 });
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 });
    let heard = heard_at_tick_960(seq);
    assert!(index_of(&heard, "off 60") < index_of(&heard, "on 60"), "{heard:?}");
}

#[test]
fn a_note_on_and_off_inside_one_block_keep_their_offsets() {
    use soundcraft_midi::{Note, Sequence};
    let mut seq = Sequence::default();
    // Ticks 955..960: the block starts at tick 952.3, so both ends are in it, 67 and 192 samples in.
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 955, length: 5 });
    let heard = heard_in_block(vec![seq], 23_808);
    let at = |what: &str| heard.iter().find(|(_, h)| h == what).unwrap_or_else(|| panic!("{what:?} not heard in {heard:?}")).0;
    assert!(at("on 60") < at("off 60"), "{heard:?}");
}

#[test]
fn a_note_whose_ends_round_to_one_sample_is_not_struck_and_left_held() {
    use soundcraft_midi::{Note, Sequence};
    // 1000 BPM at 8 kHz is half a sample a tick: ticks 1 and 2 are both sample 1.
    let mut s = Session { sample_rate: soundcraft_time::SampleRate::new(8_000).unwrap(), ..Session::default() };
    s.tempo.set_tempo(0, 1000.0).unwrap();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.order"));
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 1, length: 1 });
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 8_000, seq));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let order = Order { inner: soundcraft_dsp::create("gain").unwrap(), seen: Arc::clone(&seen) };
    let mut eng = MixEngine::new(8_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance { track: t, slot: INSTRUMENT_SLOT, id: "clap:test.order".into(), ch: 2, plugin: Box::new(order), values: None }]);
    render_block(&mut eng, &s, 0);
    let heard = seen.lock().unwrap();
    // The hit sounds, and its release follows it on the same sample, so nothing stays held.
    let notes: Vec<&(usize, String)> = heard.iter().filter(|(_, what)| what.starts_with("on ") || what.starts_with("off ")).collect();
    assert_eq!(notes.iter().map(|(_, what)| what.as_str()).collect::<Vec<_>>(), ["on 60", "off 60"], "{heard:?}");
    assert_eq!(notes[0].0, notes[1].0, "{heard:?}");
}

#[test]
fn a_pedal_down_on_the_end_tick_of_a_one_sample_note_does_not_sustain_it() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
    // 1000 BPM at 8 kHz is half a sample a tick: ticks 1 and 2 are both sample 1.
    let mut s = Session { sample_rate: soundcraft_time::SampleRate::new(8_000).unwrap(), ..Session::default() };
    s.tempo.set_tempo(0, 1000.0).unwrap();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.order"));
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 1, length: 1 });
    // The Program Change on the start tick still comes before the note.
    seq.ctrls.push(CtrlEvent { tick: 1, channel: 0, kind: CtrlKind::Program, value: 24 });
    seq.ctrls.push(CtrlEvent { tick: 2, channel: 0, kind: CtrlKind::Cc(64), value: 127 });
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 8_000, seq));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let order = Order { inner: soundcraft_dsp::create("gain").unwrap(), seen: Arc::clone(&seen) };
    let mut eng = MixEngine::new(8_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance { track: t, slot: INSTRUMENT_SLOT, id: "clap:test.order".into(), ch: 2, plugin: Box::new(order), values: None }]);
    render_block(&mut eng, &s, 0);
    let heard: Vec<String> = seen.lock().unwrap().iter().map(|(_, what)| what.clone()).collect();
    let (program, on, off, pedal) =
        (index_of(&heard, "midi C0 24"), index_of(&heard, "on 60"), index_of(&heard, "off 60"), index_of(&heard, "midi B0 64"));
    assert!(program < on && on < off && off < pedal, "{heard:?}");
}

#[test]
fn a_program_change_in_an_overlapping_clip_reaches_the_instrument_before_the_note() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
    let mut notes = Sequence::default();
    notes.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 960, length: 240 });
    let mut patch = Sequence::default();
    patch.ctrls.push(CtrlEvent { tick: 960, channel: 0, kind: CtrlKind::Program, value: 24 });
    // The clip with the note comes first, so clip order alone would strike it on the old patch.
    let heard: Vec<String> = heard_in_block(vec![notes, patch], 23_808).into_iter().filter(|(o, _)| *o == 192).map(|(_, w)| w).collect();
    assert!(index_of(&heard, "midi C0 24") < index_of(&heard, "on 60"), "{heard:?}");
}

#[test]
fn a_note_ringing_past_its_clip_ends_before_the_controllers_and_notes_of_the_same_sample() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
    let note = |pitch, start, length| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length };
    // The first clip is over at sample 12 000. Its note ends at tick 960, or a note of its pitch ends it there.
    for length in [960, 1920] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.order"));
        let ringing = Sequence { notes: vec![note(60, 0, length)], ..Sequence::default() };
        let mut next = Sequence { notes: vec![note(60, 480, 240), note(64, 480, 240)], ..Sequence::default() };
        for (kind, value) in [(CtrlKind::Program, 24), (CtrlKind::Cc(64), 127)] {
            next.ctrls.push(CtrlEvent { tick: 480, channel: 0, kind, value });
        }
        for (start, len, seq) in [(0, 12_000, ringing), (12_000, 48_000, next)] {
            let cid = s.new_clip_id();
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", start, len, seq));
        }
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let order = Order { inner: soundcraft_dsp::create("gain").unwrap(), seen: Arc::clone(&seen) };
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        eng.adopt(vec![PreparedInstance {
            track: t,
            slot: INSTRUMENT_SLOT,
            id: "clap:test.order".into(),
            ch: 2,
            plugin: Box::new(order),
            values: None,
        }]);
        // Tick 960 of the session is sample 24 000, 192 samples into this block.
        render_block(&mut eng, &s, 23_808);
        let heard: Vec<String> = seen.lock().unwrap().iter().filter(|(offset, _)| *offset == 192).map(|(_, what)| what.clone()).collect();
        let off = index_of(&heard, "off 60");
        for ctrl in ["midi C0 24", "midi B0 64"] {
            let ctrl = index_of(&heard, ctrl);
            assert!(off < ctrl && ctrl < index_of(&heard, "on 60") && ctrl < index_of(&heard, "on 64"), "{length}: {heard:?}");
        }
    }
}

/// An instrument replaced while a clip note sounds (moved or copied in, say) is struck with it.
#[test]
fn a_replaced_instrument_takes_up_the_notes_held() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.keys"));
    let mut seq = soundcraft_midi::Sequence::default();
    seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 90, release_velocity: 64, channel: 0, start: 0, length: 1920 });
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 96_000, seq));
    let keys = |heard: &Arc<std::sync::Mutex<Vec<(u8, u8)>>>| PreparedInstance {
        track: t,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.keys".into(),
        ch: 2,
        plugin: Box::new(Keys { inner: soundcraft_dsp::create("gain").unwrap(), heard: Arc::clone(heard) }),
        values: None,
    };
    let (old, new) = (Arc::new(std::sync::Mutex::new(Vec::new())), Arc::new(std::sync::Mutex::new(Vec::new())));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![keys(&old)]);
    render_block(&mut eng, &s, 0);
    render_block(&mut eng, &s, 512);
    assert_eq!(*old.lock().unwrap(), vec![(60, 90)]);
    eng.adopt(vec![keys(&new)]);
    render_block(&mut eng, &s, 1024);
    assert_eq!(*new.lock().unwrap(), vec![(60, 90)], "the new instance plays the note still held");
}

#[test]
fn notes_held_across_a_seek_are_struck_again() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.keys"));
    let mut seq = soundcraft_midi::Sequence::default();
    // A two-note chord over the first two beats at 120 BPM (0..48_000), then a note from beat 3.
    for pitch in [60, 64] {
        seq.notes.push(soundcraft_midi::Note { pitch, velocity: 90, release_velocity: 64, channel: 0, start: 0, length: 1920 });
    }
    seq.notes.push(soundcraft_midi::Note { pitch: 67, velocity: 90, release_velocity: 64, channel: 0, start: 1920, length: 960 });
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 96_000, seq));
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let keys = Keys { inner: soundcraft_dsp::create("gain").unwrap(), heard: Arc::clone(&heard) };
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance { track: t, slot: INSTRUMENT_SLOT, id: "clap:test.keys".into(), ch: 2, plugin: Box::new(keys), values: None }]);
    render_block(&mut eng, &s, 0);
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(60, 90), (64, 90)]);
    render_block(&mut eng, &s, 512);
    assert!(heard.lock().unwrap().is_empty(), "continuing playback does not strike held notes again");
    // Seek into the middle of the chord: both notes sound again from the block start.
    render_block(&mut eng, &s, 24_000);
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(60, 90), (64, 90)]);
    // Seek past the chord into the later note: only that one is chased.
    render_block(&mut eng, &s, 60_000);
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(67, 90)]);
}

#[test]
fn controllers_play_at_their_offsets_and_are_chased_after_a_seek() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.ears"));
    let cc = |tick, kind, value| soundcraft_midi::CtrlEvent { tick, channel: 0, kind, value };
    let ctrls = vec![cc(4, CtrlKind::Cc(64), 127), cc(960, CtrlKind::PitchBend, -8192), cc(1920, CtrlKind::Cc(64), 0)];
    let seq = soundcraft_midi::Sequence { ctrls, ..Default::default() };
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 48_000 * 4, seq));
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ears = Ears { inner: soundcraft_dsp::create("gain").unwrap(), heard: Arc::clone(&heard) };
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance { track: t, slot: INSTRUMENT_SLOT, id: "clap:test.ears".into(), ch: 2, plugin: Box::new(ears), values: None }]);
    render_block(&mut eng, &s, 0);
    let resets: Vec<_> = (0..16u8).map(|channel| (0, [0xB0 | channel, 121, 0])).collect();
    let mut first = resets.clone();
    first.push((100, [0xB0, 64, 127]));
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), first);
    render_block(&mut eng, &s, 36_000);
    let mut chased = resets;
    chased.extend([(0, [0xB0, 64, 127]), (0, [0xE0, 0, 0])]);
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), chased);
    render_block(&mut eng, &s, 36_512);
    assert!(heard.lock().unwrap().is_empty());
}

struct Keys {
    inner: Box<dyn Plugin>,
    heard: Arc<std::sync::Mutex<Vec<(u8, u8)>>>,
}

struct ChannelEars(Arc<std::sync::Mutex<Vec<(usize, [u8; 3])>>>);

impl Plugin for ChannelEars {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        soundcraft_dsp::create("gain").unwrap().info()
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.midi(offset, [0x90, note, velocity]);
    }
    fn note_off(&mut self, offset: usize, note: u8) {
        self.midi(offset, [0x80, note, 0]);
    }
    fn note_on_channel(&mut self, offset: usize, channel: u8, note: u8, velocity: u8) {
        self.midi(offset, [0x90 | channel, note, velocity]);
    }
    fn note_off_channel(&mut self, offset: usize, channel: u8, note: u8) {
        self.midi(offset, [0x80 | channel, note, 0]);
    }
    fn midi(&mut self, offset: usize, message: [u8; 3]) {
        self.0.lock().unwrap().push((offset, message));
    }
}

#[test]
fn midi_channels_reach_notes_controllers_and_seek_chase() {
    use soundcraft_midi::{CtrlEvent, Note, Sequence};
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.channels"));
    let seq = Sequence {
        notes: vec![
            Note { channel: 0, pitch: 60, velocity: 90, release_velocity: 64, start: 0, length: 4 },
            Note { channel: 9, pitch: 60, velocity: 100, release_velocity: 64, start: 0, length: 8 },
        ],
        ctrls: vec![
            CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(7), value: 100 },
            CtrlEvent { tick: 0, channel: 9, kind: CtrlKind::Cc(7), value: 20 },
            CtrlEvent { tick: 1, channel: 9, kind: CtrlKind::PitchBend, value: 8191 },
        ],
        ..Default::default()
    };
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "channels", 0, 48_000, seq));
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance {
        track: t,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.channels".into(),
        ch: 2,
        plugin: Box::new(ChannelEars(Arc::clone(&heard))),
        values: None,
    }]);
    render_block(&mut eng, &s, 0);
    let first = std::mem::take(&mut *heard.lock().unwrap());
    assert!(first.contains(&(0, [0x90, 60, 90])));
    assert!(first.contains(&(0, [0x99, 60, 100])), "channel-10 note-on lost: {first:?}");
    assert!(first.contains(&(100, [0x80, 60, 0])));
    assert!(first.contains(&(200, [0x89, 60, 0])), "same-pitch note-off lost its channel: {first:?}");
    assert!(first.contains(&(0, [0xB9, 7, 20])));
    assert!(first.contains(&(25, [0xE9, 127, 127])));
    render_block(&mut eng, &s, 36_000);
    let chased = std::mem::take(&mut *heard.lock().unwrap());
    assert!(chased.contains(&(0, [0xB0, 7, 100])), "channel-1 chase was overwritten: {chased:?}");
    assert!(chased.contains(&(0, [0xB9, 7, 20])));
    assert!(chased.contains(&(0, [0xE9, 127, 127])));
}

/// A note that rings past its clip on a hosted instrument is taken over by the next note of its pitch on its own
/// channel only, also when playback starts while it rings.
#[test]
fn a_ringing_note_goes_on_while_another_channel_plays_its_pitch() {
    use soundcraft_midi::{Note, Sequence};
    let note = |channel, length| Note { channel, pitch: 60, velocity: 90, release_velocity: 64, start: 0, length };
    let clip = |id, start, note| Clip::midi(soundcraft_model::ClipId(id), "c", start, 512, Sequence { notes: vec![note], ..Sequence::default() });
    // The first note is 2,000 samples long and its clip 512. The second plays its pitch at 1,025.
    for (channel, expected) in [(9, vec![(1025, 0x99), (1225, 0x89), (2000, 0x80)]), (0, vec![(1025, 0x80), (1025, 0x90), (1225, 0x80)])] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.channels"));
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips = vec![clip(900, 0, note(0, 80)), clip(901, 1025, note(channel, 8))];
        for start in [0, 512] {
            let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut eng = MixEngine::new(48_000.0, 512);
            eng.set_external_instances(true);
            eng.adopt(vec![PreparedInstance {
                track: t,
                slot: INSTRUMENT_SLOT,
                id: "clap:test.channels".into(),
                ch: 2,
                plugin: Box::new(ChannelEars(Arc::clone(&heard))),
                values: None,
            }]);
            let mut notes = Vec::new();
            for block in 0..5 {
                render_block(&mut eng, &s, start + block * 512);
                let sent = std::mem::take(&mut *heard.lock().unwrap());
                notes.extend(sent.iter().filter(|(_, m)| m[0] & 0xE0 == 0x80).map(|(at, m)| (start + block * 512 + *at as i64, m[0])));
            }
            // Within a block an instrument puts them in order of time itself.
            notes.sort_by_key(|(at, _)| *at);
            assert_eq!(notes.remove(0), (start, 0x90));
            assert_eq!(notes, expected, "channel {}, from {start}", channel + 1);
        }
    }
}

#[test]
fn live_channel_one_does_not_hold_a_hosted_clip_note_on_channel_ten() {
    use soundcraft_midi::{Note, Sequence};

    let mut s = Session::default();
    let track = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let clip = s.new_clip_id();
    let t = s.track_mut(track).unwrap();
    t.instrument = Some(Insert::new("clap:test.channels"));
    t.mixer.record_arm = true;
    let sequence = Sequence {
        notes: vec![Note { channel: 9, pitch: 60, velocity: 127, release_velocity: 64, start: 0, length: 24 }],
        ctrls: vec![],
        ..Default::default()
    };
    t.playlist_mut().unwrap().clips.push(Clip::midi(clip, "channel 10", 0, 48_000, sequence));
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance {
        track,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.channels".into(),
        ch: 2,
        plugin: Box::new(ChannelEars(Arc::clone(&heard))),
        values: None,
    }]);
    live_block(&mut eng, &s, 0, &[(0, 0x91, 60, 100)]);
    let first = std::mem::take(&mut *heard.lock().unwrap());
    assert!(first.contains(&(0, [0x99, 60, 127])));
    assert!(first.contains(&(0, [0x90, 60, 100])));
    live_block(&mut eng, &s, 512, &[]);
    assert!(heard.lock().unwrap().contains(&(88, [0x89, 60, 0])));
}

#[test]
fn seek_chase_replays_controllers_around_the_recorded_reset() {
    use soundcraft_midi::{CtrlEvent, Note, Sequence};
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.channels"));
    let ctrl = |channel, tick, kind, value| CtrlEvent { channel, tick, kind, value };
    let sequence = Sequence {
        notes: vec![Note { channel: 9, pitch: 60, velocity: 100, release_velocity: 64, start: 4, length: 4 }],
        ctrls: vec![
            ctrl(0, 1, CtrlKind::PitchBend, 1000),
            ctrl(9, 1, CtrlKind::PitchBend, 8191),
            ctrl(9, 1, CtrlKind::ChannelPressure, 100),
            ctrl(9, 1, CtrlKind::Cc(1), 90),
            ctrl(9, 1, CtrlKind::Cc(2), 100),
            ctrl(9, 1, CtrlKind::Cc(64), 0),
            ctrl(9, 1, CtrlKind::Cc(7), 80),
            ctrl(9, 1, CtrlKind::Cc(10), 40),
            ctrl(9, 1, CtrlKind::Cc(0), 1),
            ctrl(9, 1, CtrlKind::Program, 24),
            ctrl(9, 2, CtrlKind::Cc(121), 0),
            ctrl(9, 3, CtrlKind::Cc(11), 70),
            ctrl(0, 3, CtrlKind::Cc(64), 127),
            ctrl(0, 3, CtrlKind::Program, 42),
        ],
        ..Default::default()
    };
    let clip = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(clip, "reset", 0, 48_000, sequence));
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance {
        track: t,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.channels".into(),
        ch: 2,
        plugin: Box::new(ChannelEars(Arc::clone(&heard))),
        values: None,
    }]);
    render_block(&mut eng, &s, 0);
    heard.lock().unwrap().clear();
    render_block(&mut eng, &s, 90);
    let events = heard.lock().unwrap();
    let position = |message| events.iter().position(|event| *event == (0, message)).unwrap();
    let reset = events.iter().rposition(|event| *event == (0, [0xB9, 121, 0])).unwrap();
    for message in [[0xE9, 127, 127], [0xD9, 100, 0], [0xB9, 1, 90], [0xB9, 2, 100]] {
        assert!(position(message) < reset, "controller must reach the receiver before the recorded reset: {events:?}");
    }
    assert!(position([0xB9, 64, 0]) < position([0xB0, 64, 127]));
    assert!(position([0xC9, 24, 0]) < position([0xC0, 42, 0]));
    for message in [[0xE0, 104, 71], [0xB9, 7, 80], [0xB9, 10, 40], [0xB9, 0, 1], [0xC9, 24, 0], [0xB9, 11, 70]] {
        assert!(events.contains(&(0, message)), "persistent, other-channel or post-reset state missing: {message:?}");
    }
    assert!(events.contains(&(10, [0x99, 60, 100])), "note after the seek lost its channel");
    let expression = events.iter().fold(127, |value, (_, message)| match *message {
        [0xB9, 121, _] => 127,
        [0xB9, 11, next] => next,
        _ => value,
    });
    assert_eq!(expression, 70, "a historical reset overwrote the post-reset expression");
}

#[test]
fn clip_note_last_in_sample_order_is_released_when_playback_ends() {
    use soundcraft_midi::{Note, Sequence};
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let id = s.new_clip_id();
    let t = s.track_mut(track).unwrap();
    t.instrument = Some(Insert::new("clap:test.channels"));
    t.mixer.record_arm = true;
    let note = |start, length| Note { channel: 9, pitch: 60, velocity: 127, release_velocity: 64, start, length };
    let sequence = Sequence { notes: vec![note(8, 30), note(1, 2)], ctrls: vec![], ..Default::default() };
    t.playlist_mut().unwrap().clips.push(Clip::midi(id, "overlap", 0, 48_000, sequence));
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance {
        track,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.channels".into(),
        ch: 2,
        plugin: Box::new(ChannelEars(Arc::clone(&heard))),
        values: None,
    }]);
    render_block(&mut eng, &s, 0);
    let first = std::mem::take(&mut *heard.lock().unwrap());
    assert!(first.contains(&(200, [0x99, 60, 127])));
    assert!(first.contains(&(75, [0x89, 60, 0])));
    eng.monitor_only = true;
    render_block(&mut eng, &s, 512);
    let stopped = std::mem::take(&mut *heard.lock().unwrap());
    assert_eq!(stopped.iter().filter(|&&event| event == (0, [0x89, 60, 0])).count(), 1);

    eng.monitor_only = false;
    render_block(&mut eng, &s, 0);
    eng.reset();
    heard.lock().unwrap().clear();
    eng.monitor_only = true;
    render_block(&mut eng, &s, 512);
    assert!(!heard.lock().unwrap().contains(&(0, [0x89, 60, 0])), "reset already releases the note");
}

#[test]
fn seek_chase_restores_the_program_bank_before_later_bank_selects() {
    use soundcraft_midi::{CtrlEvent, Sequence};
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let id = s.new_clip_id();
    let t = s.track_mut(track).unwrap();
    t.instrument = Some(Insert::new("clap:test.channels"));
    let ctrl = |tick, kind, value| CtrlEvent { channel: 9, tick, kind, value };
    // The later MSB arrives first in traversal, and the later LSB shares the program's tick.
    let ctrls = vec![
        ctrl(3, CtrlKind::Cc(0), 4),
        ctrl(1, CtrlKind::Cc(0), 2),
        ctrl(1, CtrlKind::Cc(32), 3),
        ctrl(2, CtrlKind::Program, 24),
        ctrl(2, CtrlKind::Cc(32), 5),
    ];
    t.playlist_mut().unwrap().clips.push(Clip::midi(id, "bank", 0, 48_000, Sequence { notes: vec![], ctrls, ..Default::default() }));
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance {
        track,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.channels".into(),
        ch: 2,
        plugin: Box::new(ChannelEars(Arc::clone(&heard))),
        values: None,
    }]);
    render_block(&mut eng, &s, 100);
    let events = heard.lock().unwrap();
    let bank: Vec<_> = events
        .iter()
        .filter_map(|&(time, msg)| match msg {
            [0xB9, 0 | 32, _] | [0xC9, _, _] if time == 0 => Some(msg),
            _ => None,
        })
        .collect();
    assert_eq!(bank, [[0xB9, 0, 2], [0xB9, 32, 3], [0xC9, 24, 0], [0xB9, 32, 5], [0xB9, 0, 4]]);
}

#[test]
fn restoring_after_live_input_ends_on_the_clips_values_of_other_channels() {
    use soundcraft_midi::{CtrlEvent, Sequence};
    for leave_record in [false, true] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        tr.instrument = Some(Insert::new("clap:test.channels"));
        tr.mixer.record_arm = true;
        // A clip sets the volume and the pitch bend on channel 2; the live device moves both.
        let ctrls = vec![
            CtrlEvent { tick: 0, channel: 1, kind: CtrlKind::Cc(7), value: 40 },
            CtrlEvent { tick: 0, channel: 1, kind: CtrlKind::PitchBend, value: 1000 },
            CtrlEvent { tick: 0, channel: 1, kind: CtrlKind::Cc(0), value: 5 },
            CtrlEvent { tick: 0, channel: 1, kind: CtrlKind::Program, value: 24 },
            // Channel 3 was reset by the clip after its bend: only the mod wheel after it counts.
            CtrlEvent { tick: 0, channel: 2, kind: CtrlKind::PitchBend, value: 500 },
            CtrlEvent { tick: 1, channel: 2, kind: CtrlKind::Cc(121), value: 0 },
            CtrlEvent { tick: 2, channel: 2, kind: CtrlKind::Cc(1), value: 30 },
        ];
        let clip = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(
            clip,
            "other channel",
            0,
            48_000,
            Sequence { notes: vec![], ctrls, ..Default::default() },
        ));
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        eng.adopt(vec![PreparedInstance {
            track: t,
            slot: INSTRUMENT_SLOT,
            id: "clap:test.channels".into(),
            ch: 2,
            plugin: Box::new(ChannelEars(Arc::clone(&heard))),
            values: None,
        }]);
        live_block(&mut eng, &s, 0, &[(0, 0xB0, 7, 60), (0, 0xE0, 0, 0x7F)]);
        heard.lock().unwrap().clear();
        if leave_record {
            s.track_mut(t).unwrap().mixer.record_arm = false;
            render_block(&mut eng, &s, 512);
            heard.lock().unwrap().clear();
            render_block(&mut eng, &s, 1024);
        } else {
            eng.midi_lost = midi_port_bit(0);
            render_block(&mut eng, &s, 512);
            eng.midi_lost = 0;
        }
        let events: Vec<[u8; 3]> = heard.lock().unwrap().iter().filter(|(offset, _)| *offset == 0).map(|(_, message)| *message).collect();
        let at = |message: [u8; 3]| events.iter().rposition(|event| *event == message);
        assert_eq!(events.iter().filter(|message| message[1] == 121).count(), 1, "only channel 1 is reset: {events:?}");
        assert!(at([0xB0, 121, 0]).is_some(), "{events:?}");
        let volume = events.iter().rposition(|message| message[0] & 0xF0 == 0xB0 && message[1] == 7).unwrap();
        assert_eq!(events[volume], [0xB1, 7, 40], "the clip's volume must be the last one sent: {events:?}");
        assert!(at([0xB0, 7, 100]).unwrap() < volume, "the owed default goes before the clip's values: {events:?}");
        let bend = events.iter().rposition(|message| message[0] & 0xF0 == 0xE0).unwrap();
        assert_eq!(events[bend], [0xE1, 104, 71], "the clip's bend must be the last one sent: {events:?}");
        assert!(at([0xB2, 1, 30]).is_some(), "{events:?}");
        assert!(
            events.iter().all(|message| message[0] & 0x0F != 2 || message[0] == 0xB2 && message[1] == 1),
            "a value the reset cleared came back: {events:?}"
        );
        assert!(events.iter().all(|message| !matches!(message[0], 0xC1) && !(message[0] == 0xB1 && message[1] == 0)), "a patch changed: {events:?}");
    }
}

#[test]
fn seek_chase_respects_same_tick_reset_order() {
    use soundcraft_midi::{CtrlEvent, Sequence};
    for bend_after_reset in [false, true] {
        let bend = CtrlEvent { tick: 1, channel: 9, kind: CtrlKind::PitchBend, value: 1000 };
        let reset = CtrlEvent { tick: 1, channel: 9, kind: CtrlKind::Cc(121), value: 0 };
        let ctrls = if bend_after_reset { vec![reset, bend] } else { vec![bend, reset] };
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.channels"));
        let clip = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(
            clip,
            "reset order",
            0,
            48_000,
            Sequence { notes: vec![], ctrls, ..Default::default() },
        ));
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        eng.adopt(vec![PreparedInstance {
            track: t,
            slot: INSTRUMENT_SLOT,
            id: "clap:test.channels".into(),
            ch: 2,
            plugin: Box::new(ChannelEars(Arc::clone(&heard))),
            values: None,
        }]);
        render_block(&mut eng, &s, 0);
        heard.lock().unwrap().clear();
        render_block(&mut eng, &s, 90);
        let events = heard.lock().unwrap();
        let bend = events.iter().position(|event| *event == (0, [0xE9, 104, 71])).unwrap();
        let reset = events.iter().rposition(|event| *event == (0, [0xB9, 121, 0])).unwrap();
        assert_eq!(bend > reset, bend_after_reset, "same-tick event order lost: {events:?}");
    }
}

impl Plugin for Keys {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn note_on(&mut self, _offset: usize, note: u8, velocity: u8) {
        self.heard.lock().unwrap().push((note, velocity));
    }
}

#[test]
fn real_time_properties_reach_the_instrument() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.keys"));
    let mut seq = soundcraft_midi::Sequence::default();
    seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480 });
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 48_000, seq));
    s.edit.values.insert(format!("rtp.{}.transpose", t.0), 12.0);
    s.edit.values.insert(format!("rtp.{}.velocity", t.0), -20.0);
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let keys = Keys { inner: soundcraft_dsp::create("gain").unwrap(), heard: Arc::clone(&heard) };
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance { track: t, slot: INSTRUMENT_SLOT, id: "clap:test.keys".into(), ch: 2, plugin: Box::new(keys), values: None }]);
    render_block(&mut eng, &s, 0);
    assert_eq!(*heard.lock().unwrap(), vec![(72, 80)]);
}

/// Every note on/off and controller an instrument heard, at its timeline sample.
struct Wire {
    inner: Box<dyn Plugin>,
    block: Arc<std::sync::atomic::AtomicI64>,
    heard: Arc<std::sync::Mutex<Vec<(i64, [u8; 3])>>>,
}

impl Wire {
    fn push(&self, offset: usize, msg: [u8; 3]) {
        let at = self.block.load(std::sync::atomic::Ordering::Relaxed) + offset as i64;
        self.heard.lock().unwrap().push((at, msg));
    }
}

impl Plugin for Wire {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.push(offset, [0x90, note, velocity]);
    }
    fn note_off(&mut self, offset: usize, note: u8) {
        self.push(offset, [0x80, note, 0]);
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        // The start resets every channel's controllers, which the clip walk does not report.
        if !(msg[0] & 0xF0 == 0xB0 && msg[1..] == [121, 0]) {
            self.push(offset, msg);
        }
    }
}

/// The external MIDI output reads clips through `clip_events` in windows of its own size. The
/// instrument, fed block by block, must hear the same events at the same places, with Real-Time
/// Properties and the MIDI Track Offset applied, including events on block boundaries, and the
/// same chased controllers when it starts. The walk reports a note already sounding at the start
/// too: the instrument strikes it there (its note chase).
#[test]
fn the_shared_clip_walk_matches_what_the_instrument_plays_block_by_block() {
    for (rtp, offset) in [(false, 0.0), (true, -700.0), (true, 1300.0)] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.wire"));
        let note = |pitch, velocity, start, length| soundcraft_midi::Note { pitch, velocity, release_velocity: 64, channel: 0, start, length };
        let cc = |tick, kind, value| soundcraft_midi::CtrlEvent { tick, channel: 0, kind, value };
        let mut seq = soundcraft_midi::Sequence::default();
        // Ticks 64 apart are 512 samples at 120 bpm and 48 kHz: starts on block boundaries.
        seq.notes.extend([note(60, 30, 0, 64), note(62, 90, 64, 200), note(64, 127, 130, 7), note(60, 60, 64, 64)]);
        seq.ctrls.extend([cc(10, CtrlKind::Cc(7), 100), cc(128, CtrlKind::Program, 5), cc(300, CtrlKind::PitchBend, 900)]);
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 48_000, seq));
        if rtp {
            s.edit.values.insert(format!("rtp.{}.transpose", t.0), 5.0);
            s.edit.values.insert(format!("rtp.{}.velocity", t.0), -10.0);
            s.edit.values.insert(format!("rtp.{}.duration", t.0), 150.0);
        }
        s.edit.values.insert(format!("midi.offset.{}", t.0), offset);
        let block = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let wire = Wire { inner: soundcraft_dsp::create("gain").unwrap(), block: Arc::clone(&block), heard: Arc::clone(&heard) };
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        eng.adopt(vec![PreparedInstance {
            track: t,
            slot: INSTRUMENT_SLOT,
            id: "clap:test.wire".into(),
            ch: 2,
            plugin: Box::new(wire),
            values: None,
        }]);
        for b in 0..24 {
            block.store(b * 512, std::sync::atomic::Ordering::Relaxed);
            render_block(&mut eng, &s, b * 512);
        }
        let track = s.track(t).unwrap();
        let shift = midi_offset(&s, track);
        // Playing from 0 first chases what the offset moved before it.
        let mut walked = Vec::new();
        chase_events(&s, track, -shift, |_, message| walked.push((0, message)));
        clip_events(&s, track, -shift, 24 * 512 - shift, |event| match event {
            ClipEvent::Note { on, off, pitch, velocity } => {
                walked.push(((on + shift).max(0), [0x90, pitch, velocity]));
                walked.push((off + shift, [0x80, pitch, 0]));
            }
            ClipEvent::Ctrl { at, message, .. } => walked.push((at + shift, message)),
        });
        walked.retain(|(at, _)| (0..24 * 512).contains(at));
        let mut played = heard.lock().unwrap().clone();
        played.sort();
        walked.sort();
        assert!(!walked.is_empty());
        assert_eq!(played, walked, "rtp {rtp}, offset {offset}");
    }
}

/// Plays `s` for 24 blocks of 512 samples on an instrument that hears what it is sent, with `change` made to the session
/// before the block at `at`. Returns what it heard from there on.
fn heard_after_a_change(s: Session, id: &str, at: i64, change: impl FnOnce(&mut Session)) -> Vec<(i64, [u8; 3])> {
    let mut change = Some(change);
    heard_from(s, id, at, |pos, s, _| {
        if pos == at {
            change.take().unwrap()(s);
        }
    })
}

/// [`heard_after_a_change`], with `before` called ahead of every block with its place: it can change the session, and
/// play auditions and live input in that block.
fn heard_from(mut s: Session, id: &str, at: i64, mut before: impl FnMut(i64, &mut Session, &mut MixEngine)) -> Vec<(i64, [u8; 3])> {
    let t = s.tracks[0].id;
    s.track_mut(t).unwrap().instrument = Some(Insert::new(id));
    let block = Arc::new(std::sync::atomic::AtomicI64::new(0));
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let wire = Wire { inner: soundcraft_dsp::create("gain").unwrap(), block: Arc::clone(&block), heard: Arc::clone(&heard) };
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance { track: t, slot: INSTRUMENT_SLOT, id: id.into(), ch: 2, plugin: Box::new(wire), values: None }]);
    for pos in (0..24).map(|b| b * 512) {
        if pos == at {
            heard.lock().unwrap().clear();
        }
        block.store(pos, std::sync::atomic::Ordering::Relaxed);
        eng.audition.clear();
        eng.midi.clear();
        before(pos, &mut s, &mut eng);
        render_block(&mut eng, &s, pos);
    }
    std::mem::take(&mut *heard.lock().unwrap())
}

/// One track with a clip of a second at the session start, holding `notes` (pitch, start and length in ticks of 25
/// samples) and `ctrls`.
fn one_midi_clip(notes: &[(u8, i64, i64)], ctrls: &[(i64, CtrlKind, i32)]) -> Session {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let mut seq = soundcraft_midi::Sequence::default();
    seq.notes.extend(notes.iter().map(|&(pitch, start, length)| soundcraft_midi::Note {
        pitch,
        velocity: 100,
        release_velocity: 64,
        channel: 0,
        start,
        length,
    }));
    seq.ctrls.extend(ctrls.iter().map(|&(tick, kind, value)| soundcraft_midi::CtrlEvent { tick, channel: 0, kind, value }));
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 48_000, seq));
    s
}

fn set_offset(s: &mut Session, samples: f64) {
    let key = format!("midi.offset.{}", s.tracks[0].id.0);
    s.edit.values.insert(key, samples);
}

/// Lowering the track's offset moves the block past the end of a note that sounds: it ends there (#4308). A note
/// that still sounds at the new place goes on, and ends once.
#[test]
fn a_lowered_offset_ends_the_notes_whose_end_it_skips() {
    // 60 ends at sample 2000 and 64 at 10000. The change at 1536 goes on from 3584.
    for global in [false, true] {
        let s = one_midi_clip(&[(60, 0, 80), (64, 0, 400)], &[]);
        let heard = heard_after_a_change(s, "clap:test.wire", 3 * 512, |s| {
            if global {
                s.edit.values.insert(GLOBAL_MIDI_OFFSET.into(), -2048.0);
            } else {
                set_offset(s, -2048.0);
            }
        });
        assert_eq!(heard, [(3 * 512, [0x80, 60, 0]), (10_000 - 2048, [0x80, 64, 0])], "global {global}");
    }
}

/// Raising it moves the block back to before a note that sounds: that ends, and is struck again at its new place.
#[test]
fn a_raised_offset_ends_a_note_before_it_strikes_it_again() {
    let s = one_midi_clip(&[(60, 40, 80)], &[]);
    let heard = heard_after_a_change(s, "clap:test.wire", 3 * 512, |s| set_offset(s, 2048.0));
    assert_eq!(heard, [(3 * 512, [0x80, 60, 0]), (1000 + 2048, [0x90, 60, 100]), (3000 + 2048, [0x80, 60, 0])]);
}

/// The sustain pedal holds notes over their note-offs, so a pedal-up that is skipped has to be sent too.
#[test]
fn a_lowered_offset_lifts_the_pedal_whose_end_it_skips() {
    for lift in [CtrlKind::Cc(64), CtrlKind::Cc(121)] {
        let s = one_midi_clip(&[(60, 0, 40)], &[(10, CtrlKind::Cc(64), 127), (100, lift, 0)]);
        let heard = heard_after_a_change(s, "clap:test.wire", 3 * 512, |s| set_offset(s, -2048.0));
        assert_eq!(heard, [(3 * 512, [0xB0, 64, 0])], "{lift:?}");
    }
}

#[test]
fn a_lowered_offset_lifts_the_pedal_even_if_it_goes_down_again() {
    for pedal in [64, 66, 69] {
        for lift in [CtrlKind::Cc(pedal), CtrlKind::Cc(121)] {
            let mut s = one_midi_clip(&[(60, 0, 40)], &[(10, CtrlKind::Cc(pedal), 127), (60, lift, 0), (110, CtrlKind::Cc(pedal), 127)]);
            let ClipContent::Midi { sequence } = &mut s.tracks[0].playlist_mut().unwrap().clips[0].content else { panic!("a MIDI clip") };
            sequence.ctrls.iter_mut().for_each(|c| c.channel = 2);
            // The release is exactly where the old offset would have started this block.
            set_offset(&mut s, 36.0);
            let heard = heard_after_a_change(s, "clap:test.wire", 3 * 512, |s| set_offset(s, -2048.0));
            assert_eq!(heard, [(3 * 512, [0xB2, pedal, 0]), (3 * 512, [0xB2, pedal, 127])], "{pedal} {lift:?}");
        }
    }
}

/// The notes whose end is skipped end before the pedal of the new place goes down, or it would hold them.
#[test]
fn a_moved_offset_ends_the_notes_before_the_pedal_of_the_new_place_goes_down() {
    // 60 ends at sample 2000, and the pedal goes down at 2250. The change at 1536 goes on from 3584.
    let s = one_midi_clip(&[(60, 0, 80)], &[(90, CtrlKind::Cc(64), 127), (300, CtrlKind::Cc(64), 0)]);
    let heard = heard_after_a_change(s, "clap:test.wire", 3 * 512, |s| set_offset(s, -2048.0));
    assert_eq!(heard, [(3 * 512, [0x80, 60, 0]), (3 * 512, [0xB0, 64, 127]), (7500 - 2048, [0xB0, 64, 0])]);
}

/// The same in the block that gives the clips their controllers back after live input moved them.
#[test]
fn a_moved_offset_ends_the_notes_before_the_controllers_live_input_let_go_of_come_back() {
    let s = one_midi_clip(&[(60, 0, 80)], &[(90, CtrlKind::Cc(64), 127), (300, CtrlKind::Cc(64), 0)]);
    let heard = heard_from(s, "clap:test.wire", 3 * 512, |pos, s, eng| {
        // The mod wheel moves in the second block, and the track stops listening in the third.
        s.tracks[0].mixer.input_monitor = pos < 2 * 512;
        if pos == 512 {
            eng.midi.push(LiveMidi { offset: 0, port: 0, status: 0xB0, data1: 1, data2: 90, echo: false });
        }
        if pos == 3 * 512 {
            set_offset(s, -2048.0);
        }
    });
    let place = |msg| heard.iter().position(|h| *h == (3 * 512, msg)).unwrap();
    assert!(place([0x80, 60, 0]) < place([0xB0, 64, 127]), "{heard:?}");
}

/// An audition that holds the same pitch keeps the note when the clip's end is skipped, and ends it when it is let go,
/// also in the block of the change.
#[test]
fn a_moved_offset_leaves_a_note_to_the_audition_that_holds_it_too() {
    // 60 ends at sample 2000. The change at 1536 goes on from 3584.
    for released in [3 * 512, 5 * 512] {
        let s = one_midi_clip(&[(60, 0, 80)], &[]);
        let heard = heard_from(s, "clap:test.wire", 3 * 512, |pos, s, eng| {
            let track = s.tracks[0].id;
            if pos == 512 {
                eng.audition.push(Audition { track, event: AuditionEvent::On { note: 60, velocity: 100 } });
            }
            if pos == 3 * 512 {
                set_offset(s, -2048.0);
            }
            if pos == released {
                eng.audition.push(Audition { track, event: AuditionEvent::Off { note: 60 } });
            }
        });
        assert_eq!(heard, [(released, [0x80, 60, 0])]);
    }
}

/// A program change in the part that is skipped is sent, with its bank. One from before is not sent again.
#[test]
fn a_moved_offset_sends_the_program_change_it_skips() {
    let ctrls =
        [(5, CtrlKind::Cc(0), 1), (5, CtrlKind::Program, 2), (100, CtrlKind::Cc(0), 3), (100, CtrlKind::Program, 5), (300, CtrlKind::Program, 9)];
    let last = |at| (at, [0xC0, 9, 0]);
    // The change is at 1536, and tick 100 is at sample 2500.
    let skipped = heard_after_a_change(one_midi_clip(&[], &ctrls), "clap:test.wire", 3 * 512, |s| set_offset(s, -2048.0));
    assert_eq!(skipped, [(1536, [0xB0, 0, 3]), (1536, [0xC0, 5, 0]), last(7500 - 2048)]);
    let ahead = heard_after_a_change(one_midi_clip(&[], &ctrls), "clap:test.wire", 3 * 512, |s| set_offset(s, -20.0));
    assert_eq!(ahead, [(2480, [0xB0, 0, 3]), (2480, [0xC0, 5, 0]), last(7480)]);
}

/// The track's Real-Time Properties delay moves the clips as its offset does.
#[test]
fn a_smaller_delay_lifts_the_pedal_whose_end_it_skips() {
    let mut s = one_midi_clip(&[(60, 0, 40)], &[(10, CtrlKind::Cc(64), 127), (70, CtrlKind::Cc(64), 0)]);
    let key = format!("rtp.{}.delay", s.tracks[0].id.0);
    s.edit.values.insert(key.clone(), 40.0);
    let heard = heard_after_a_change(s, "clap:test.wire", 4 * 512, |s| {
        s.edit.values.insert(key, 0.0);
    });
    assert_eq!(heard, [(4 * 512, [0xB0, 64, 0])]);
}

/// A larger one takes back a bend that is ahead again, also one from just before the change.
#[test]
fn a_larger_delay_takes_back_the_bend_that_is_ahead_again() {
    // The change is at 2048. Tick 81 is at sample 2025, and then at 4525.
    let s = one_midi_clip(&[], &[(81, CtrlKind::PitchBend, 4096)]);
    let key = format!("rtp.{}.delay", s.tracks[0].id.0);
    let heard = heard_after_a_change(s, "clap:test.wire", 4 * 512, |s| {
        s.edit.values.insert(key, 100.0);
    });
    assert_eq!(heard, [(4 * 512, [0xE0, 0, 64]), (4525, [0xE0, 0, 96])]);
}

/// Raising it over the first pedal-down and bend takes them back until they come again, on their own channel.
#[test]
fn a_raised_offset_takes_back_the_controllers_that_are_ahead_again() {
    let mut s = one_midi_clip(&[], &[(10, CtrlKind::Cc(64), 127), (20, CtrlKind::PitchBend, 4096)]);
    let ClipContent::Midi { sequence } = &mut s.tracks[0].playlist_mut().unwrap().clips[0].content else { panic!("a MIDI clip") };
    sequence.ctrls[1].channel = 2;
    let heard = heard_after_a_change(s, "clap:test.wire", 3 * 512, |s| set_offset(s, 2048.0));
    let (back, again): (Vec<_>, Vec<_>) = heard.into_iter().partition(|(at, _)| *at == 3 * 512);
    let mut back: Vec<_> = back.into_iter().map(|(_, message)| message).collect();
    back.sort_unstable();
    assert_eq!(back, [[0xB0, 64, 0], [0xE2, 0, 64]]);
    assert_eq!(again.iter().map(|(at, message)| (*at, message[0])).collect::<Vec<_>>(), [(250 + 2048, 0xB0), (500 + 2048, 0xE2)]);
}

#[test]
fn a_raised_offset_keeps_a_built_in_synths_pedal_down_when_another_channel_set_it() {
    let play = |second_pedal| {
        let mut s = one_midi_clip(&[(60, 0, 40)], &[(10, CtrlKind::Cc(64), 127)]);
        s.tracks[0].instrument = Some(Insert::new("subtractive_synth"));
        if second_pedal {
            let ClipContent::Midi { sequence } = &mut s.tracks[0].playlist_mut().unwrap().clips[0].content else { panic!("a MIDI clip") };
            sequence.ctrls.push(soundcraft_midi::CtrlEvent { tick: 55, channel: 2, kind: CtrlKind::Cc(64), value: 127 });
        }
        let mut eng = MixEngine::new(48_000.0, 512);
        for pos in (0..3).map(|b| b * 512) {
            render_block(&mut eng, &s, pos);
        }
        // Move back to sample 1236, after the note-off but before channel 3's pedal-down.
        set_offset(&mut s, 300.0);
        (3..24).map(|b| render_block(&mut eng, &s, b * 512)).collect::<Vec<_>>()
    };
    let held = play(false);
    assert!(held[15..].iter().any(|sample| sample.abs() > 1e-3));
    assert_eq!(play(true), held);
}

/// An All Notes Off from before a note that sounds is not sent again when the offset moves: it would end the note. The
/// built-in synth obeys one. Nor is a bend that a reset on another channel took back: that synth has one bend for all.
#[test]
fn a_moved_offset_does_not_bring_back_what_a_built_in_synth_is_done_with() {
    let play = |ctrls: &[(i64, CtrlKind, i32)]| {
        let mut s = one_midi_clip(&[(60, 10, 1024)], ctrls);
        s.tracks[0].instrument = Some(Insert::new("subtractive_synth"));
        let ClipContent::Midi { sequence } = &mut s.tracks[0].playlist_mut().unwrap().clips[0].content else { panic!("a MIDI clip") };
        sequence.ctrls.iter_mut().take(1).for_each(|c| c.channel = 2);
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut out = Vec::new();
        for pos in (0..40).map(|b| b * 512) {
            if pos == 3 * 512 {
                set_offset(&mut s, -1.0);
            }
            out.push(render_block(&mut eng, &s, pos));
        }
        out
    };
    let plain = play(&[]);
    assert!(plain[30..].iter().any(|x| x.abs() > 1e-3), "the note still sounds");
    assert_eq!(play(&[(0, CtrlKind::Cc(123), 0)]), plain);
    assert_eq!(play(&[(0, CtrlKind::PitchBend, 4096), (1, CtrlKind::Cc(121), 0)]), plain);
}

#[test]
fn a_moved_offset_skips_note_killing_messages_when_live_controllers_are_restored() {
    for lose_port in [false, true] {
        let s = one_midi_clip(&[(60, 10, 1024)], &[(0, CtrlKind::Cc(120), 0), (1, CtrlKind::Cc(123), 0), (4, CtrlKind::Cc(1), 35)]);
        let heard = heard_from(s, "clap:test.wire", 3 * 512, |pos, s, eng| {
            s.tracks[0].mixer.input_monitor = lose_port || pos < 2 * 512;
            if pos == 512 {
                eng.midi.push(LiveMidi { offset: 0, port: 0, status: 0xB0, data1: 1, data2: 90, echo: false });
            }
            eng.midi_lost = if lose_port && pos == 3 * 512 { midi_port_bit(0) } else { 0 };
            if pos == 3 * 512 {
                set_offset(s, -2048.0);
            }
        });
        assert!(heard.iter().all(|(_, [status, cc, _])| *status != 0xB0 || !matches!(cc, 120 | 123)), "{heard:?}");
        assert_eq!(heard.last(), Some(&(3 * 512, [0xB0, 1, 35])), "{heard:?}");
    }
}

/// When live input lets go just before, or as the offset moves, the first channel's controllers are restored in the same
/// block. The skipped program change keeps its bank then: the move does not send it again after the bank that waits for
/// the next one. Another channel gets its skipped program change from the move.
#[test]
fn a_moved_offset_keeps_the_bank_of_a_program_change_that_a_restore_sent() {
    for lose_port in [false, true] {
        let mut s = one_midi_clip(&[], &[(5, CtrlKind::Cc(0), 1), (5, CtrlKind::Program, 2), (100, CtrlKind::Program, 5), (110, CtrlKind::Cc(0), 3)]);
        let ClipContent::Midi { sequence } = &mut s.tracks[0].playlist_mut().unwrap().clips[0].content else { panic!("a MIDI clip") };
        let second: Vec<_> = sequence.ctrls.iter().map(|c| soundcraft_midi::CtrlEvent { channel: 1, ..*c }).collect();
        sequence.ctrls.extend(second);
        let heard = heard_from(s, "clap:test.wire", 0, |pos, s, eng| {
            s.tracks[0].mixer.input_monitor = lose_port || pos < 2 * 512;
            if pos == 512 {
                eng.midi.push(LiveMidi { offset: 0, port: 0, status: 0xB0, data1: 1, data2: 90, echo: false });
            }
            eng.midi_lost = if lose_port && pos == 3 * 512 { midi_port_bit(0) } else { 0 };
            if pos == 3 * 512 {
                set_offset(s, -2048.0);
            }
        });
        for channel in 0..2 {
            let (mut bank, mut patch) = (0, (0, 0));
            for (_, [status, data1, data2]) in heard.iter().filter(|(_, message)| message[0] & 0x0F == channel) {
                match (status & 0xF0, data1) {
                    (0xB0, 0) => bank = *data2,
                    (0xC0, program) => patch = (bank, *program),
                    _ => {}
                }
            }
            assert_eq!((patch, bank), ((1, 5), 3), "port lost: {lose_port}, channel {channel}: {heard:?}");
        }
    }
}

/// A delay can change the order of overlapping clips, because nothing plays before the start of its clip. The program
/// that is the latest at the new place stays, and a skipped one from before it is not sent.
#[test]
fn a_smaller_delay_leaves_a_later_program_of_an_overlapping_clip() {
    let bank_and_program = |tick, bank, program| [(tick, CtrlKind::Cc(0), bank), (tick, CtrlKind::Program, program)];
    // The second clip starts at sample 2000. The change is at 3072, and moves tick 200 from sample 5000 to 1000.
    for (second, want) in [
        (bank_and_program(0, 2, 9), vec![]),
        // The program of the second clip is ahead: its bank waits for it, and the skipped one gets its own.
        ([(0, CtrlKind::Cc(0), 2), (400, CtrlKind::Program, 9)], vec![[0xB0, 0, 1], [0xC0, 5, 0], [0xB0, 0, 2], [0xC0, 9, 0]]),
    ] {
        let mut s = one_midi_clip(&[], &bank_and_program(200, 1, 5));
        let other = one_midi_clip(&[], &second).tracks[0].clips()[0].clone();
        let id = s.new_clip_id();
        s.tracks[0].playlist_mut().unwrap().clips.push(Clip { id, start: 2000, ..other });
        let key = format!("rtp.{}.delay", s.tracks[0].id.0);
        let heard = heard_after_a_change(s, "clap:test.wire", 6 * 512, |s| {
            s.edit.values.insert(key, -160.0);
        });
        assert_eq!(heard.into_iter().map(|(_, message)| message).collect::<Vec<_>>(), want);
    }
}

/// The instrument is on the program, in the bank, that is the latest at the new place, whatever earlier moves did: one
/// that was left out, or that was played before another one, is sent. One that the instrument has is not sent again.
#[test]
fn a_moved_midi_track_gets_the_program_of_its_new_place_when_it_does_not_have_it() {
    let (bank, program) = (CtrlKind::Cc(0), CtrlKind::Program);
    // The second clip starts at sample 2000. A delay of -160 moves tick 200 of the first one from sample 5000 to 1000.
    let (down, up, late) = ((-160.0, 0.0), (0.0, 0.0), (0.0, 2048.0));
    let first = [(200, bank, 1), (200, program, 5)];
    let second = [(0, bank, 2), (0, program, 9)];
    let (five, nine) = ([[0xB0, 0, 1], [0xC0, 5, 0]], [[0xB0, 0, 2], [0xC0, 9, 0]]);
    let one = [(0, bank, 1), (0, program, 5), (200, bank, 2), (200, program, 9)];
    let same = [(0, bank, 1), (0, program, 5), (200, bank, 1), (200, program, 5)];
    let waits = [(0, bank, 1), (0, program, 5), (200, bank, 2), (400, program, 9)];
    // (what, the clips, (sample, delay and offset) of each move, what is sent by the moves and after the first one)
    let cases: [(_, &[_], &[_], &[(i64, (f64, f64))], &[[u8; 3]]); 7] = [
        ("left out by the first move", &first, &second, &[(6 * 512, down), (12 * 512, up)], &five),
        ("played before the other one", &first, &second, &[(12 * 512, down)], &nine),
        ("the first place again", &first, &second, &[(12 * 512, down), (13 * 512, up)], &[nine, five].concat()),
        ("a skipped bank comes before it", &first[..1], &second[1..], &[(6 * 512, down)], &[five[0], nine[1]]),
        ("ahead again", &one, &[], &[(12 * 512, late)], &[five, nine].concat()),
        ("ahead again, but the same", &same, &[], &[(12 * 512, late)], &five),
        ("only the waiting bank is ahead again", &waits, &[], &[(12 * 512, late)], &[five[0], nine[0], nine[1]]),
    ];
    for (what, first, second, moves, want) in cases {
        let mut s = one_midi_clip(&[], first);
        let other = one_midi_clip(&[], second).tracks[0].clips()[0].clone();
        let id = s.new_clip_id();
        s.tracks[0].playlist_mut().unwrap().clips.push(Clip { id, start: 2000, ..other });
        let key = format!("rtp.{}.delay", s.tracks[0].id.0);
        let heard = heard_from(s, "clap:test.wire", moves[0].0, |pos, s, _| {
            for (_, (delay, offset)) in moves.iter().filter(|(at, _)| *at == pos) {
                s.edit.values.insert(key.clone(), *delay);
                set_offset(s, *offset);
            }
        });
        assert_eq!(heard.into_iter().map(|(_, message)| message).collect::<Vec<_>>(), want, "{what}");
    }
}

/// An instrument with one part for all channels is on the latest program of them all. When a move sends an older one of
/// another channel, the latest is sent again after it, with its bank. Otherwise it is not: with a part for each channel
/// that would be a needless repeat.
#[test]
fn a_move_leaves_an_instrument_with_one_part_on_the_latest_program_of_all_channels() {
    let (bank, program) = (CtrlKind::Cc(0), CtrlKind::Program);
    // The second clip starts at sample 2000. A delay of -160 moves tick 200 of the first one from sample 5000 to 1000.
    let (down, up, late) = ((-160.0, 0.0), (0.0, 0.0), (0.0, -2048.0));
    let (back, skipped) = ([(0, program, 1), (200, program, 5)], [(200, program, 5)]);
    let second = [(0, bank, 2), (0, program, 9), (20, bank, 3)];
    let nine = [[0xB1, 0, 2], [0xC1, 9, 0], [0xB1, 0, 3]];
    // (what, the channels of the clips, the first clip, the places before and after the move at sample 3072, what it sends)
    let cases: [(_, [u8; 2], &[_], [(f64, f64); 2], &[[u8; 3]]); 5] = [
        ("the first channel goes back", [0, 1], &back, [down, up], &[&[[0xC0, 1, 0]][..], &nine].concat()),
        ("the first channel's is skipped", [0, 1], &skipped, [up, down], &[&[[0xC0, 5, 0]][..], &nine].concat()),
        ("the skipped one is the latest", [0, 1], &skipped, [up, late], &[[0xC0, 5, 0]]),
        ("nothing is sent", [0, 1], &back, [up, (0.0, -20.0)], &[]),
        ("live input's program is on top of the latest", [1, 0], &back, [down, up], &[[0xC1, 1, 0]]),
    ];
    for (what, channels, first, places, want) in cases {
        let mut s = one_midi_clip(&[], first);
        let other = one_midi_clip(&[], &second).tracks[0].clips()[0].clone();
        let id = s.new_clip_id();
        s.tracks[0].playlist_mut().unwrap().clips.push(Clip { id, start: 2000, ..other });
        for (clip, channel) in s.tracks[0].playlist_mut().unwrap().clips.iter_mut().zip(channels) {
            let ClipContent::Midi { sequence } = &mut clip.content else { panic!("a MIDI clip") };
            sequence.ctrls.iter_mut().for_each(|c| c.channel = channel);
        }
        let key = format!("rtp.{}.delay", s.tracks[0].id.0);
        let heard = heard_from(s, "clap:test.wire", 6 * 512, |pos, s, eng| {
            let (delay, offset) = places[usize::from(pos >= 6 * 512)];
            s.edit.values.insert(key.clone(), delay);
            set_offset(s, offset);
            s.tracks[0].mixer.input_monitor = true;
            // Live input plays the first channel. Only the last case has the latest program there.
            if channels[1] == 0 && pos == 5 * 512 {
                eng.midi.push(LiveMidi { status: 0xC0, data1: 7, ..Default::default() });
            }
        });
        let at_move = heard.into_iter().filter(|(at, _)| *at == 6 * 512);
        assert_eq!(at_move.map(|(_, message)| message).collect::<Vec<_>>(), want, "{what}");
    }
}

/// A program that live input chose after the clips' stays when the offset moves the clips back to before theirs.
#[test]
fn a_raised_offset_leaves_the_program_that_live_input_chose() {
    let s = one_midi_clip(&[], &[(0, CtrlKind::Program, 5), (30, CtrlKind::Program, 9)]);
    let heard = heard_from(s, "clap:test.wire", 3 * 512, |pos, s, eng| {
        s.tracks[0].mixer.input_monitor = true;
        if pos == 2 * 512 {
            eng.midi.push(LiveMidi { status: 0xC0, data1: 7, ..Default::default() });
        }
        if pos == 3 * 512 {
            set_offset(s, 1024.0);
        }
    });
    assert_eq!(heard, [(750 + 1024, [0xC0, 9, 0])]);
}

/// A program that a move skips takes the place of a live one only if it is sent. One that an older move left out, because a
/// later one of another clip counts, is still no reason at the next move to go over the live program.
#[test]
fn a_move_replaces_a_live_program_only_with_one_that_it_sends() {
    let (bank, program) = (CtrlKind::Cc(0), CtrlKind::Program);
    let skipped = [(200, bank, 1), (200, program, 5)];
    // Live input chooses program 7 at sample 2560. A delay of -160 then moves tick 200 from sample 5000 to 1000.
    let cases: [(_, &[_], i64, f64, &[[u8; 3]]); 2] = [
        ("the second clip's program counts, and none is sent", &[(0, bank, 2), (0, program, 9)], 2000, 0.0, &[]),
        ("the skipped one is sent, and then the one before it", &[(0, program, 9)], 0, 2048.0, &[[0xB0, 0, 1], [0xC0, 5, 0], [0xC0, 9, 0]]),
    ];
    for (what, other, start, offset, want) in cases {
        let mut s = one_midi_clip(&[], &skipped);
        let other = one_midi_clip(&[], other).tracks[0].clips()[0].clone();
        let id = s.new_clip_id();
        s.tracks[0].playlist_mut().unwrap().clips.push(Clip { id, start, ..other });
        let key = format!("rtp.{}.delay", s.tracks[0].id.0);
        let heard = heard_from(s, "clap:test.wire", 6 * 512, |pos, s, eng| {
            s.tracks[0].mixer.input_monitor = true;
            match pos / 512 {
                5 => eng.midi.push(LiveMidi { status: 0xC0, data1: 7, ..Default::default() }),
                6 => drop(s.edit.values.insert(key.clone(), -160.0)),
                12 => {
                    s.edit.values.insert(key.clone(), 0.0);
                    set_offset(s, offset);
                }
                _ => {}
            }
        });
        let at_moves = heard.into_iter().filter(|(at, _)| *at < 13 * 512 && at % 512 == 0);
        assert_eq!(at_moves.map(|(_, message)| message).collect::<Vec<_>>(), want, "{what}");
    }
}

/// A live program stays when the clips move, also once so many other controllers came in that its value is forgotten. One
/// that a clip has replaced since does not.
#[test]
fn a_moved_offset_leaves_a_live_program_whose_value_is_forgotten() {
    let clip = [(0, CtrlKind::Program, 5), (30, CtrlKind::Program, 9), (130, CtrlKind::Program, 11)];
    // Live input chooses program 7 in the block at 1024, after the clip's second program at sample 750. The offset then moves
    // the clip back to where its first program counts. The third one sounds at sample 3250.
    for (moved, offset, want) in [(4, 1536.0, vec![]), (8, 4096.0, vec![[0xC0, 5, 0]])] {
        let s = one_midi_clip(&[], &clip);
        let heard = heard_from(s, "clap:test.wire", moved * 512, |pos, s, eng| {
            s.tracks[0].mixer.input_monitor = true;
            match pos / 512 {
                2 => eng.midi.push(LiveMidi { status: 0xC0, data1: 7, ..Default::default() }),
                3 => {
                    // The pedal (CC 64) is not one of the values that are kept.
                    let others = (33..).filter(|cc| *cc != 64).take(crate::live_midi::MAX_LIVE_CTRLS);
                    eng.midi.extend(others.map(|data1| LiveMidi { status: 0xB0, data1, ..Default::default() }));
                }
                _ => {}
            }
            if pos == moved * 512 {
                set_offset(s, offset);
            }
        });
        let at_move = heard.into_iter().filter(|(at, [status, ..])| *at == moved * 512 && *status == 0xC0);
        assert_eq!(at_move.map(|(_, message)| message).collect::<Vec<_>>(), want, "moved at block {moved}");
    }
}

/// What a clip set after live input is what the instrument keeps when the offset moves: the old live value does not go
/// on top of it again. One that live input set after the clip does. The clip's only program or bank is sent when it was
/// skipped, not again.
#[test]
fn a_moved_offset_sends_only_the_live_controllers_the_clips_have_not_replaced() {
    let kinds = [
        (CtrlKind::PitchBend, 4096, [0xE0, 0, 96], [0xE0, 0, 64]),
        (CtrlKind::Cc(7), 100, [0xB0, 7, 100], [0xB0, 7, 0]),
        (CtrlKind::Cc(1), 35, [0xB0, 1, 35], [0xB0, 1, 90]),
        (CtrlKind::Cc(0), 3, [0xB0, 0, 3], [0xB0, 0, 1]),
        (CtrlKind::Program, 9, [0xC0, 9, 0], [0xC0, 5, 0]),
    ];
    // The clip's value sounds at sample 750, the live one before it in an earlier block or in the same one, or after it.
    // Skipped: the clip's is at 1750, and the offset moves past it at 1536.
    for (kind, value, clip, live) in kinds {
        for (at, tick, offset, clip_wins) in [(0, 30, -10.0, true), (600, 30, -10.0, true), (800, 30, -10.0, false), (600, 70, -512.0, true)] {
            let s = one_midi_clip(&[(60, 10, 400)], &[(tick, kind, value)]);
            let heard = heard_from(s, "clap:test.wire", 3 * 512, |pos, s, eng| {
                s.tracks[0].mixer.input_monitor = true;
                if pos == at / 512 * 512 {
                    let [status, data1, data2] = live;
                    eng.midi.push(LiveMidi { offset: (at % 512) as u32, port: 0, status, data1, data2, echo: false });
                }
                if pos == 3 * 512 {
                    set_offset(s, offset);
                }
            });
            let sent: Vec<_> = heard.into_iter().filter(|(_, message)| !matches!(message[0], 0x80 | 0x90)).map(|(_, message)| message).collect();
            if matches!(kind, CtrlKind::Program | CtrlKind::Cc(0)) {
                let skipped: &[[u8; 3]] = if offset == -512.0 { &[clip] } else { &[] };
                assert_eq!(sent, skipped, "{kind:?}, live at {at}");
            } else {
                assert_eq!(sent.last(), Some(if clip_wins { &clip } else { &live }), "{kind:?}, live at {at}: {sent:?}");
            }
        }
    }
}

/// When a live source goes away, the values of the others go on top of the clips' again. An offset that moves after that
/// leaves them there, also one that a clip had replaced before.
#[test]
fn a_moved_offset_keeps_the_live_controller_put_back_on_top_when_another_source_went_away() {
    // The clip's bend sounds at sample 750, after the live one.
    let s = one_midi_clip(&[(60, 10, 400)], &[(30, CtrlKind::PitchBend, 4096)]);
    let heard = heard_from(s, "clap:test.wire", 2 * 512, |pos, s, eng| {
        s.tracks[0].mixer.input_monitor = true;
        if pos == 0 {
            eng.midi.push(LiveMidi { offset: 0, port: 0, status: 0xE0, data1: 0, data2: 90, echo: false });
            eng.midi.push(LiveMidi { offset: 0, port: 1, status: 0xB0, data1: 1, data2: 50, echo: false });
        }
        eng.midi_lost = if pos == 2 * 512 { midi_port_bit(1) } else { 0 };
        if pos == 3 * 512 {
            set_offset(s, -10.0);
        }
    });
    let last_bend = |until: i64| heard.iter().rfind(|(pos, message)| *pos <= until && message[0] == 0xE0).map(|(_, message)| *message);
    assert_eq!(last_bend(2 * 512), Some([0xE0, 0, 90]), "the other source went away: {heard:?}");
    assert_eq!(last_bend(i64::MAX), Some([0xE0, 0, 90]), "the offset moved: {heard:?}");
}

/// A pedal down that playback sends after a one-sample note of its sample comes after a reset on that sample too, where
/// the offset moves past both and where a seek sends them again.
#[test]
fn a_chased_pedal_down_after_a_one_sample_note_follows_the_reset_of_its_sample() {
    // 1000 BPM at 8 kHz is half a sample a tick: ticks 1 and 2 are both sample 1.
    let mut s = Session { sample_rate: soundcraft_time::SampleRate::new(8_000).unwrap(), ..Session::default() };
    s.tempo.set_tempo(0, 1000.0).unwrap();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.wire"));
    let mut seq = soundcraft_midi::Sequence::default();
    seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 1, length: 1 });
    let ctrls = [(0, CtrlKind::Cc(64), 127), (2, CtrlKind::Cc(64), 127), (2, CtrlKind::Cc(121), 0)];
    seq.ctrls.extend(ctrls.map(|(tick, kind, value)| soundcraft_midi::CtrlEvent { tick, channel: 0, kind, value }));
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 8_000, seq));
    let block = Arc::new(std::sync::atomic::AtomicI64::new(0));
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let engine = || {
        let wire = Wire { inner: soundcraft_dsp::create("gain").unwrap(), block: Arc::clone(&block), heard: Arc::clone(&heard) };
        let mut eng = MixEngine::new(8_000.0, 512);
        eng.set_external_instances(true);
        eng.adopt(vec![PreparedInstance {
            track: t,
            slot: INSTRUMENT_SLOT,
            id: "clap:test.wire".into(),
            ch: 2,
            plugin: Box::new(wire),
            values: None,
        }]);
        eng
    };

    // The first block ends just before sample 1, and the change skips it.
    set_offset(&mut s, 511.0);
    let mut eng = engine();
    render_block(&mut eng, &s, 0);
    heard.lock().unwrap().clear();
    set_offset(&mut s, 509.0);
    block.store(512, std::sync::atomic::Ordering::Relaxed);
    render_block(&mut eng, &s, 512);
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), [(512, [0xB0, 64, 0]), (512, [0xB0, 64, 127])]);

    // A start past them.
    set_offset(&mut s, 0.0);
    render_block(&mut engine(), &s, 512);
    let heard = heard.lock().unwrap();
    let last = heard.iter().rev().find(|(_, [status, cc, _])| *status == 0xB0 && matches!(cc, 64 | 121));
    assert_eq!(last.map(|(_, message)| *message), Some([0xB0, 64, 127]), "{heard:?}");
}

/// A live key that goes up before the clips strike its pitch later in the block ends its own note there, whether the
/// offset moved the strike into the block or not, and when the track stops listening.
#[test]
fn a_live_release_before_the_clips_strike_the_pitch_ends_the_live_note() {
    // 60 sounds from sample 1000 to 3000. (the change, the block of the release, the release, the clip's new place)
    for (change, block, released, moved) in [("offset", 3 * 512, 3 * 512 + 50, 800), ("key", 512, 512 + 50, 0), ("input", 512, 512, 0)] {
        let s = one_midi_clip(&[(60, 40, 80)], &[]);
        let mut heard = heard_from(s, "clap:test.wire", block, |pos, s, eng| {
            s.tracks[0].mixer.input_monitor = change != "input" || pos < block;
            if pos == 0 {
                eng.midi.push(LiveMidi { offset: 0, port: 0, status: 0x90, data1: 60, data2: 90, echo: false });
            }
            if pos == block && change == "offset" {
                set_offset(s, 800.0);
            }
            if pos == block && change != "input" {
                eng.midi.push(LiveMidi { offset: 50, port: 0, status: 0x80, data1: 60, data2: 0, echo: false });
            }
        });
        heard.sort_by_key(|(at, _)| *at);
        let expected = [(released, [0x80, 60, 0]), (1000 + moved, [0x90, 60, 100]), (3000 + moved, [0x80, 60, 0])];
        assert_eq!(heard, expected, "{change}");
    }
}

/// A clip deleted while its note sounds takes the note's end with it.
#[test]
fn a_clip_deleted_while_its_note_sounds_ends_the_note() {
    let s = one_midi_clip(&[(60, 0, 1024)], &[]);
    let heard = heard_after_a_change(s, "clap:test.wire", 3 * 512, |s| {
        let t = s.tracks[0].id;
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.clear();
    });
    assert_eq!(heard, [(3 * 512, [0x80, 60, 0])]);
}

/// The chase sends each controller's last value. Channel-mode messages (CC 120-127, such as
/// Reset All Controllers) are not values to restore: chased in number order they would go out
/// after the controllers and wipe them, whenever they were recorded. They are left out.
#[test]
fn the_chase_leaves_out_channel_mode_messages_so_they_cannot_wipe_the_chased_controllers() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let cc = |tick, n, value| soundcraft_midi::CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(n), value };
    let mut seq = soundcraft_midi::Sequence::default();
    // Reset All Controllers, then the volume: the device should end up with the volume.
    seq.ctrls.extend([cc(0, 121, 0), cc(10, 7, 100), cc(20, 123, 0), cc(30, 120, 0)]);
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 48_000, seq));
    let mut chased = Vec::new();
    let sent = chase_events(&s, s.track(t).unwrap(), 40_000, |_, message| chased.push(message));
    assert!(chased.contains(&[0xB0, 7, 100]), "{chased:?}");
    assert!(chased.iter().all(|m| !(m[0] & 0xF0 == 0xB0 && m[1] >= 120)), "no channel-mode message is chased: {chased:?}");
    assert_eq!(sent >> 120, 0, "nor reported as chased");
}

fn render_block(eng: &mut MixEngine, s: &Session, pos: i64) -> f32 {
    let mut out = vec![vec![0.0f32; 512]; 2];
    eng.render(s, pos, 512, &mut out);
    out[0][500]
}

/// External instances are adopted into their slot, wrong-channel ones are retired, and removing an
/// insert or leaving an instance unclaimed retires it instead of dropping it on the audio thread.
#[test]
fn external_instances_are_adopted_and_retired() {
    let (mut s, t) = session_with_dc(0.5, 48_000);
    let mut ins = Insert::new("clap:test.fake");
    ins.params.insert("gain".into(), -6.0);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    let specs = instance_specs(&s);
    assert_eq!(specs, vec![InstanceSpec { track: t, slot: 0, id: "clap:test.fake".into(), ch: 1, state: None, impulse: None }]);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    // Nothing to adopt yet: the slot passes audio through (and sync never tried to load a
    // CLAP plugin on this thread).
    let dry = render_block(&mut eng, &s, 0);
    assert!(dry > 0.3, "{dry}");
    let sets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut gain = soundcraft_dsp::create("gain").unwrap();
    gain.prepare(48_000.0, 512, 1);
    let fake = Stateful { inner: gain, blob: Vec::new(), sets: Arc::clone(&sets) };
    // An instance for the wrong channel count is retired, not used.
    let wrong = Stateful { inner: soundcraft_dsp::create("gain").unwrap(), blob: Vec::new(), sets: Arc::clone(&sets) };
    eng.adopt(vec![PreparedInstance { track: t, slot: 0, id: "clap:test.fake".into(), ch: 2, plugin: Box::new(wrong), values: None }]);
    assert!(render_block(&mut eng, &s, 512) > 0.3);
    assert_eq!(eng.take_retired().len(), 1);
    eng.adopt(vec![PreparedInstance { track: t, slot: 0, id: "clap:test.fake".into(), ch: 1, plugin: Box::new(fake), values: None }]);
    let mut wet = 0.0;
    for b in 2..20 {
        wet = render_block(&mut eng, &s, b * 512);
    }
    assert!((wet / dry - 0.501).abs() < 0.01, "{wet} vs {dry}");
    assert!(sets.load(std::sync::atomic::Ordering::Relaxed) > 0, "no stored state: session params are pushed");
    assert!(eng.take_retired().is_empty());
    // Removing the insert retires the instance instead of dropping it here.
    s.track_mut(t).unwrap().mixer.inserts[0] = None;
    render_block(&mut eng, &s, 20 * 512);
    assert_eq!(eng.take_retired().len(), 1);
    // Instances nobody claims are retired too; drain_plugins empties the engine.
    eng.adopt(vec![PreparedInstance {
        track: t,
        slot: 3,
        id: "clap:x".into(),
        ch: 1,
        plugin: soundcraft_dsp::create("gain").unwrap(),
        values: None,
    }]);
    render_block(&mut eng, &s, 21 * 512);
    assert_eq!(eng.take_retired().len(), 1);
    assert!(eng.drain_plugins().is_empty());
}

/// Call counts of a [`Flusher`] and whether it has an editor edit to flush.
#[derive(Default)]
struct FlushCounts {
    flush: std::sync::atomic::AtomicUsize,
    process: std::sync::atomic::AtomicUsize,
    wants_flush: std::sync::atomic::AtomicBool,
}

impl FlushCounts {
    /// Number of `flush` calls the plugin answered.
    fn flushes(&self) -> usize {
        self.flush.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Number of `process` calls.
    fn processes(&self) -> usize {
        self.process.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Gives the plugin an editor edit to flush (its next `flush` consumes it).
    fn want(&self) {
        self.wants_flush.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A hosted plugin that behaves like a CLAP one: it only counts a flush when it asked for one.
struct Flusher {
    inner: Box<dyn Plugin>,
    counts: Arc<FlushCounts>,
    /// Puts out NaN, which takes the slot out as failed.
    nan: bool,
}

impl Plugin for Flusher {
    /// Delegates to the wrapped plugin.
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    /// Delegates to the wrapped plugin.
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    /// Delegates to the wrapped plugin.
    fn reset(&mut self) {
        self.inner.reset();
    }
    /// Delegates to the wrapped plugin.
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    /// Delegates to the wrapped plugin.
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    /// Counts the call and processes through the wrapped plugin; with `nan` the output is then
    /// overwritten with NaN.
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.counts.process.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.process(io, frames);
        if self.nan {
            io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = f32::NAN));
        }
    }
    /// Counts a flush only if an edit was wanted, and consumes the want.
    fn flush(&mut self) {
        if self.counts.wants_flush.swap(false, std::sync::atomic::Ordering::Relaxed) {
            self.counts.flush.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// A [`Flusher`] around a `gain` plugin for `slot` of `track`, with its counters.
fn flusher(track: TrackId, slot: usize, ch: usize) -> (PreparedInstance, Arc<FlushCounts>) {
    flusher_with(track, slot, ch, false)
}

/// Like [`flusher`], with `nan` choosing whether the plugin puts out NaN (and so fails its slot).
fn flusher_with(track: TrackId, slot: usize, ch: usize, nan: bool) -> (PreparedInstance, Arc<FlushCounts>) {
    let counts = Arc::new(FlushCounts::default());
    let mut inner = soundcraft_dsp::create("gain").unwrap();
    inner.prepare(48_000.0, 512, ch);
    let plugin = Box::new(Flusher { inner, counts: Arc::clone(&counts), nan });
    (PreparedInstance { track, slot, id: "clap:test.flush".into(), ch, plugin, values: None }, counts)
}

/// `flush_requested` reaches exactly the plugins that asked (instrument, track, master and aux
/// inserts), answers each request once, and never processes.
#[test]
fn flush_requested_reaches_the_plugins_that_asked_without_processing() {
    // An instrument, a track insert, a master insert and an aux insert, with the transport
    // stopped and the input monitored (`monitor_only`: the render skips an instrument strip that
    // plays no live MIDI).
    let mut s = synth_session(-6.0);
    let synth = s.tracks[0].id;
    s.track_mut(synth).unwrap().instrument = Some(Insert::new("clap:test.flush"));
    let audio = add_dc_track(&mut s, 0.5, 48_000);
    s.track_mut(audio).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.flush"));
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.flush"));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.flush"));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.monitor_only = true;
    let mut counts = Vec::new();
    for (track, slot, ch) in [(synth, INSTRUMENT_SLOT, 2), (audio, 0, 1), (master, 0, 2), (aux, 0, 2)] {
        let (inst, c) = flusher(track, slot, ch);
        eng.adopt(vec![inst]);
        counts.push(c);
    }
    // One block places the instances (and processes the inserts, which is not what we count).
    render_block(&mut eng, &s, 0);
    let processed: Vec<usize> = counts.iter().map(|c| c.processes()).collect();
    eng.flush_requested();
    assert!(counts.iter().all(|c| c.flushes() == 0), "nobody asked");
    for (i, who) in counts.iter().enumerate() {
        who.want();
        eng.flush_requested();
        for (j, c) in counts.iter().enumerate() {
            assert_eq!(c.flushes(), usize::from(j <= i), "flush {j} after the request of {i}");
        }
        eng.flush_requested();
        assert_eq!(who.flushes(), 1, "a request is answered once");
    }
    let after: Vec<usize> = counts.iter().map(|c| c.processes()).collect();
    assert_eq!(after, processed, "flushing never processes");
}

/// A plugin that was just processed is not flushed: `process` answers its request, and a request
/// raised after it waits for the next call.
#[test]
fn a_processed_slot_is_left_alone_until_the_next_flush_call() {
    let (mut s, a) = session_with_dc(0.5, 48_000);
    s.track_mut(a).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.flush"));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let (inst, counts) = flusher(a, 0, 1);
    eng.adopt(vec![inst]);
    render_block(&mut eng, &s, 0);
    counts.want();
    eng.flush_requested();
    assert_eq!(counts.flushes(), 0, "processed since the last call");
    eng.flush_requested();
    assert_eq!(counts.flushes(), 1, "not processed since");
}

/// A slot that failed is skipped by `flush_requested` until `reset` brings it back.
#[test]
fn a_failed_slot_is_not_flushed() {
    let (mut s, a) = session_with_dc(0.5, 48_000);
    s.track_mut(a).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.flush"));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let (inst, counts) = flusher_with(a, 0, 1, true);
    eng.adopt(vec![inst]);
    render_block(&mut eng, &s, 0);
    assert_eq!(eng.meters[&a].plugin_failures.count, 1, "the slot failed");
    counts.want();
    eng.flush_requested();
    assert_eq!(counts.flushes(), 0, "a failed slot is left alone");
    eng.reset();
    eng.flush_requested();
    assert_eq!(counts.flushes(), 1, "after the reset it answers again");
}

/// Counts the impulse responses its plugin is handed.
struct Handed {
    inner: Box<dyn Plugin>,
    loads: Arc<std::sync::atomic::AtomicUsize>,
}

impl Plugin for Handed {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn load_impulse(&mut self, impulse: Option<&dyn soundcraft_dsp::SampleSource>) -> bool {
        self.loads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.load_impulse(impulse)
    }
}

#[test]
fn a_realtime_engine_is_handed_a_reverb_with_its_response_worked_out() {
    use std::sync::atomic::Ordering::Relaxed;
    let (mut s, t) = session_with_dc(0.5, 48_000 * 4);
    // A response is brought to one loudness, so `n` equal samples play a steady level √n times as high.
    let response = |n: usize| Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![1.0; n]] }));
    s.pool.insert(SourceId(910), response(4));
    s.pool.insert(SourceId(911), response(2));
    let mut ins = Insert::new("ir_reverb");
    ins.params.insert("mix".into(), 100.0);
    ins.sample = Some(SourceId(910));
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    let specs = instance_specs(&s);
    assert_eq!(specs, vec![InstanceSpec { track: t, slot: 0, id: "ir_reverb".into(), ch: 1, state: None, impulse: Some(SourceId(910)) }]);
    let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let prepared = |s: &Session| {
        let spec = instance_specs(s).remove(0);
        let made = create_spec_instance(&spec, s, 48_000.0, 512).unwrap();
        vec![PreparedInstance {
            track: t,
            slot: 0,
            id: spec.id,
            ch: spec.ch,
            plugin: Box::new(Handed { inner: made.plugin, loads: Arc::clone(&loads) }),
            values: None,
        }]
    };
    let settled = |eng: &mut MixEngine, s: &Session, from: i64| (from..from + 20).map(|b| render_block(eng, s, b * 512)).last().unwrap();
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    // Nothing handed over yet: the engine does not make the reverb itself, the track plays dry.
    let dry = render_block(&mut eng, &s, 0);
    assert!(dry > 0.3, "{dry}");
    eng.adopt(prepared(&s));
    let wet = settled(&mut eng, &s, 1);
    assert!((wet / dry - 2.0).abs() < 1e-3, "{wet}");
    // Another response: the engine keeps playing the instance it has until the next one arrives.
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().sample = Some(SourceId(911));
    let wet = settled(&mut eng, &s, 21);
    assert!((wet / dry - 2.0).abs() < 1e-3, "{wet}");
    eng.adopt(prepared(&s));
    let wet = settled(&mut eng, &s, 41);
    assert!((wet / dry - 2f32.sqrt()).abs() < 1e-3, "{wet}");
    // Cleared: the engine frees nothing itself and plays what it has until the reverb without a
    // response arrives, which passes the track.
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().sample = None;
    let wet = settled(&mut eng, &s, 61);
    assert!((wet / dry - 2f32.sqrt()).abs() < 1e-3, "{wet}");
    eng.adopt(prepared(&s));
    let wet = settled(&mut eng, &s, 81);
    assert!((wet / dry - 1.0).abs() < 1e-3, "{wet}");
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().sample = Some(SourceId(911));
    assert_eq!(loads.load(Relaxed), 0, "no response is worked out or freed while rendering");
    assert_eq!(eng.take_retired().len(), 2);
    // Offline the engine works the response out itself, and again when only the response changes.
    let mut offline = MixEngine::new(48_000.0, 512);
    let wet = settled(&mut offline, &s, 0);
    assert!((wet / dry - 2f32.sqrt()).abs() < 1e-3, "{wet}");
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().sample = Some(SourceId(910));
    let wet = settled(&mut offline, &s, 21);
    assert!((wet / dry - 2.0).abs() < 1e-3, "{wet}");
}

/// Another response while the track plays: the reverb that takes over has its settings from its first
/// sample. On the way there from the default Mix, it would let the dry track through.
#[test]
fn a_reverb_handed_over_while_the_track_plays_starts_at_its_mix() {
    let (mut s, t) = session_with_dc(0.5, 48_000 * 4);
    // Both answer a tenth of a second late: until then a reverb that is all wet is silent.
    let mut late = vec![0.0; 4801];
    late[4800] = 1.0;
    let mut ins = Insert::new("ir_reverb");
    ins.params.insert("mix".into(), 100.0);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let mut out = vec![vec![0.0f32; 512]; 2];
    let mut pos = 0;
    for id in [SourceId(910), SourceId(911)] {
        s.pool.insert(id, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![late.clone()] })));
        s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().sample = Some(id);
        let spec = instance_specs(&s).remove(0);
        let plugin = create_spec_instance(&spec, &s, 48_000.0, 512).unwrap().plugin;
        eng.adopt(vec![PreparedInstance { track: t, slot: 0, id: spec.id, ch: spec.ch, plugin, values: None }]);
        let mut peaks = Vec::new();
        for _ in 0..20 {
            eng.render(&s, pos, 512, &mut out);
            pos += 512;
            peaks.push(out[0].iter().fold(0.0f32, |m, v| m.max(v.abs())));
        }
        assert!(peaks[..9].iter().all(|p| *p < 1e-4), "the dry track is heard: {peaks:?}");
        assert!(peaks[10] > 0.3, "then the room answers: {peaks:?}");
    }
}

struct Nan(Box<dyn Plugin>);

impl Plugin for Nan {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.0.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.0.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = f32::NAN));
    }
    fn latency(&self) -> usize {
        self.0.latency()
    }
}

fn nan(track: TrackId, slot: usize, ch: usize) -> Vec<PreparedInstance> {
    vec![PreparedInstance {
        track,
        slot,
        id: "clap:test.nan".into(),
        ch,
        plugin: Box::new(Nan(soundcraft_dsp::create("gain").unwrap())),
        values: None,
    }]
}

#[test]
fn an_insert_that_puts_out_nan_is_taken_out_until_the_next_reset() {
    let (mut s, a) = session_with_dc(0.5, 48_000);
    let b = add_dc_track(&mut s, 0.5, 48_000);
    s.track_mut(a).unwrap().mixer.inserts[2] = Some(Insert::new("clap:test.nan"));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let both = render_block(&mut eng, &s, 0);
    eng.adopt(nan(a, 2, 1));
    let only_b = render_block(&mut eng, &s, 512);
    assert!(only_b > 0.3 && (only_b - both / 2.0).abs() < 1e-6, "{only_b} vs {both}");
    assert_eq!(eng.meters[&a].plugin_failures, PluginFailures { count: 1, last: 2 });
    assert_eq!(eng.meters[&b].plugin_failures, PluginFailures::default());
    assert_eq!(render_block(&mut eng, &s, 1024), both);
    eng.reset();
    assert_eq!(render_block(&mut eng, &s, 1536), only_b);
    assert_eq!(eng.meters[&a].plugin_failures.count, 2);
}

/// A plugin that fails again after its one reset retry stays failed for the session, instead of
/// oscillating the track's latency (and its delay-line reallocations) on every stop/seek (#919).
#[test]
fn a_repeatedly_failing_insert_gets_only_one_reset_retry() {
    let (mut s, a) = session_with_dc(0.5, 48_000);
    let _b = add_dc_track(&mut s, 0.5, 48_000);
    s.track_mut(a).unwrap().mixer.inserts[2] = Some(Insert::new("clap:test.nan"));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let both = render_block(&mut eng, &s, 0);
    eng.adopt(nan(a, 2, 1));
    let only_b = render_block(&mut eng, &s, 512);
    assert!((only_b - both / 2.0).abs() < 1e-6, "{only_b} vs {both}");
    // While failed it passes the track's audio through, dry.
    assert_eq!(render_block(&mut eng, &s, 1024), both);
    // The first reset grants the single retry; it fails again.
    eng.reset();
    assert_eq!(render_block(&mut eng, &s, 1536), only_b);
    assert_eq!(eng.meters[&a].plugin_failures.count, 2);
    // A later reset does not retry it again: the block stays dry and the count does not move.
    eng.reset();
    assert_eq!(render_block(&mut eng, &s, 2048), both);
    assert_eq!(eng.meters[&a].plugin_failures.count, 2);
}

#[test]
fn nan_from_an_instrument_or_a_master_insert_is_contained() {
    let mut s = synth_session(-6.0);
    let synth = s.tracks[0].id;
    s.track_mut(synth).unwrap().instrument = Some(Insert::new("clap:test.nan"));
    let b = add_dc_track(&mut s, 0.5, 48_000);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(nan(synth, INSTRUMENT_SLOT, 2));
    let only_b = render_block(&mut eng, &s, 0);
    assert!(only_b > 0.3, "{only_b}");
    assert_eq!(eng.meters[&synth].plugin_failures, PluginFailures { count: 1, last: INSTRUMENT_SLOT });
    assert_eq!(eng.meters[&b].plugin_failures, PluginFailures::default());
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(m).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.nan"));
    let failed = |eng: &MixEngine, s: &Session, bus| eng.failed_plugins(s, bus, Range::new(0, 4096));
    eng.adopt(nan(m, 0, 2));
    assert_eq!(render_block(&mut eng, &s, 512), 0.0);
    assert_eq!(eng.meters[&m].plugin_failures, PluginFailures { count: 1, last: 0 });
    assert_eq!(render_block(&mut eng, &s, 1024), only_b);
    assert_eq!(failed(&eng, &s, None), [(synth, INSTRUMENT_SLOT), (m, 0)]);
    // Muted, the synth is heard only by a send before its fader.
    s.track_mut(synth).unwrap().mixer.mute = true;
    render_block(&mut eng, &s, 1536);
    assert_eq!(failed(&eng, &s, None), [(m, 0)]);
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    s.track_mut(synth).unwrap().mixer.sends[0] = Some(soundcraft_model::SendSlot::new(Route::Bus(bus)));
    let send = |s: &mut Session, change: fn(&mut soundcraft_model::SendSlot)| change(s.track_mut(synth).unwrap().mixer.sends[0].as_mut().unwrap());
    send(&mut s, |x| x.pre_fader = true);
    render_block(&mut eng, &s, 2048);
    assert_eq!(failed(&eng, &s, Some(bus)), [], "a new send is all the way down");
    send(&mut s, |x| x.level_db = 0.0);
    assert_eq!(failed(&eng, &s, None), [(m, 0)], "nothing plays the bus");
    assert_eq!(failed(&eng, &s, Some(bus)), [(synth, INSTRUMENT_SLOT)], "the master fader comes after the busses");
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    render_block(&mut eng, &s, 2560);
    assert_eq!(failed(&eng, &s, None), [(synth, INSTRUMENT_SLOT), (m, 0)]);
    s.track_mut(aux).unwrap().mixer.volume_db = -144.0;
    assert_eq!(failed(&eng, &s, None), [(m, 0)], "a fader all the way down");
    // Its VCA master and trim automation add to it before silence is decided.
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(vca).unwrap().mixer.volume_db = 12.0;
    let all = [(synth, INSTRUMENT_SLOT), (m, 0)];
    assert_eq!(failed(&eng, &s, None), all, "the VCA lifts it");
    for t in [aux, vca] {
        s.track_mut(t).unwrap().mixer.volume_db = -80.0;
    }
    assert_eq!(failed(&eng, &s, None), [(m, 0)], "-160 dB together");
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    s.track_mut(aux).unwrap().lane_mut(&trim).points =
        [(0, 0.0), (100, 30.0), (200, 0.0)].map(|(at, value)| soundcraft_model::AutomationPoint { at, value }).into();
    assert_eq!(failed(&eng, &s, None), all, "trim lifts it for a while");
    for (range, heard) in [((200, 4096), &all[1..]), ((0, 40), &all[1..]), ((60, 90), &all[..]), ((110, 4096), &all[..])] {
        assert_eq!(eng.failed_plugins(&s, None, Range::new(range.0, range.1)), heard, "{range:?}");
    }
    s.track_mut(vca).unwrap().inactive = true;
    s.track_mut(aux).unwrap().lane_mut(&trim).points.clear();
    assert_eq!(failed(&eng, &s, None), all, "the mixer leaves an inactive VCA out");
    // A master turned all the way down lets nothing through, and doesn't touch the busses.
    s.track_mut(m).unwrap().mixer.volume_db = -144.0;
    assert_eq!((failed(&eng, &s, None), failed(&eng, &s, Some(bus))), (vec![], vec![(synth, INSTRUMENT_SLOT)]));
    s.track_mut(m).unwrap().mixer.volume_db = 0.0;
    s.track_mut(vca).unwrap().mixer.volume_db = 0.0;
    s.track_mut(aux).unwrap().mixer.volume_db = 0.0;
    s.track_mut(aux).unwrap().mixer.mute = true;
    render_block(&mut eng, &s, 3072);
    assert_eq!(failed(&eng, &s, None), [(m, 0)]);
    // A muted send counts again once a mute lane is read, and not by a lane the mixer skips.
    let heard = [(synth, INSTRUMENT_SLOT)];
    send(&mut s, |x| x.mute = true);
    assert_eq!(failed(&eng, &s, Some(bus)), []);
    s.track_mut(synth).unwrap().lane_mut(&AutoParam::SendMute(0)).points.push(soundcraft_model::AutomationPoint { at: 0, value: 0.0 });
    assert_eq!(failed(&eng, &s, Some(bus)), heard);
    s.busses.iter_mut().find(|b| b.id == bus).unwrap().format = ChannelFormat::Ambisonics(1);
    assert_eq!(failed(&eng, &s, Some(bus)), [], "the mixer reads no mute lane into an ambisonic bus");
    s.busses.iter_mut().find(|b| b.id == bus).unwrap().format = ChannelFormat::Stereo;
    s.track_mut(synth).unwrap().mixer.automation_mode = soundcraft_model::AutomationMode::Off;
    assert_eq!(failed(&eng, &s, Some(bus)), []);
    // A send can also go to the main mix, where a bus doesn't hear it.
    send(&mut s, |x| (x.mute, x.target) = (false, Route::Main));
    assert_eq!((failed(&eng, &s, None), failed(&eng, &s, Some(bus))), (all.to_vec(), vec![]));
}

/// A render names the plugins that could not be made, but only those it would have been heard with.
#[test]
fn a_render_names_the_plugins_missing_from_it() {
    let mut s = synth_session(-6.0);
    let synth = s.tracks[0].id;
    s.track_mut(synth).unwrap().instrument = Some(Insert::new("clap:test.gone"));
    let missing = |s: &Session, bus| {
        let mut render = RangeRender::new(s, bus, Range::new(0, 64), 64);
        render.next_block(s);
        render.missing_plugins(s)
    };
    let the_synth = [(synth, INSTRUMENT_SLOT)];
    assert_eq!(missing(&s, None), the_synth);

    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(aux).unwrap().mixer.inserts[1] = Some(Insert::new("vst3:gone"));
    assert_eq!(missing(&s, Some(bus)), [], "nothing plays into the bus");
    s.track_mut(synth).unwrap().mixer.sends[0] = Some(soundcraft_model::SendSlot::new(Route::Bus(bus)));
    s.track_mut(synth).unwrap().mixer.sends[0].as_mut().unwrap().level_db = 0.0;
    s.track_mut(synth).unwrap().mixer.sends[0].as_mut().unwrap().pre_fader = true;
    s.track_mut(synth).unwrap().mixer.mute = true;
    assert_eq!(missing(&s, Some(bus)), the_synth);
    assert_eq!(missing(&s, None), [(synth, INSTRUMENT_SLOT), (aux, 1)], "a muted synth is heard through its pre-fader send");
    s.track_mut(aux).unwrap().mixer.mute = true;
    assert_eq!(missing(&s, None), []);
    s.track_mut(aux).unwrap().mixer.mute = false;
    s.track_mut(aux).unwrap().mixer.inserts[1].as_mut().unwrap().bypass = true;
    assert_eq!(missing(&s, None), the_synth, "a bypassed plugin isn't missed");
    s.track_mut(synth).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
    assert_eq!(missing(&s, None), []);
    s.track_mut(synth).unwrap().lane_mut(&AutoParam::SendMute(0)).set_point(0, 0.0);
    assert_eq!(missing(&s, None), the_synth, "automation opens the send");
    // Mute automation silences it like the mute itself, unless it opens somewhere in the range.
    s.track_mut(synth).unwrap().mixer.mute = false;
    s.track_mut(synth).unwrap().mixer.sends[0] = None;
    assert_eq!(missing(&s, None), the_synth);
    for (at, value) in [(0, 1.0), (32, 0.0)] {
        s.track_mut(synth).unwrap().lane_mut(&AutoParam::Mute).set_point(at, value);
    }
    assert_eq!(missing(&s, None), the_synth, "it is heard from halfway on");
    s.track_mut(synth).unwrap().lane_mut(&AutoParam::Mute).set_point(32, 1.0);
    assert_eq!(missing(&s, None), []);
    s.track_mut(synth).unwrap().mixer.automation_mode = soundcraft_model::AutomationMode::Off;
    assert_eq!(missing(&s, None), the_synth, "the lane isn't read");
    // So does that of its VCA Master.
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    s.track_mut(synth).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(vca).unwrap().lane_mut(&AutoParam::Mute).set_point(0, 1.0);
    assert_eq!(missing(&s, None), []);
    s.track_mut(vca).unwrap().lane_mut(&AutoParam::Mute).set_point(32, 0.0);
    assert_eq!(missing(&s, None), the_synth, "the VCA Master opens it halfway");
}

#[test]
fn failed_inserts_stop_contributing_latency_until_reset() {
    for kind in [TrackKind::Audio, TrackKind::Aux, TrackKind::Folder, TrackKind::Master] {
        for block in [64, 512] {
            let mut s = Session::default();
            s.edit.delay_compensation = true;
            let source = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            let mut impulse = vec![0.0; block * 6];
            for at in [block, block * 2, block * 4] {
                impulse[at] = 0.25;
            }
            s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![impulse.clone(), impulse] })));
            let cid = s.new_clip_id();
            s.track_mut(source).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "impulses", SourceId(900), 0, 0, (block * 6) as i64));
            let target = if kind == TrackKind::Audio { source } else { s.add_track(kind, ChannelFormat::Stereo, None) };
            if matches!(kind, TrackKind::Aux | TrackKind::Folder) {
                let bus = s.add_bus("Return", ChannelFormat::Stereo);
                s.track_mut(source).unwrap().mixer.output = Route::Bus(bus);
                s.track_mut(target).unwrap().mixer.input = Route::Bus(bus);
            }
            let mut failed = Insert::new("clap:test.nan");
            failed.params.insert("lookahead".into(), 5.0);
            let mut healthy = Insert::new("compressor");
            healthy.params.insert("lookahead".into(), 1.0);
            healthy.params.insert("ratio".into(), 1.0);
            let tr = s.track_mut(target).unwrap();
            tr.mixer.inserts[0] = Some(failed);
            tr.mixer.inserts[1] = Some(healthy);
            let mut plugin = soundcraft_dsp::create("compressor").unwrap();
            plugin.prepare(48_000.0, block, 2);
            let mut eng = MixEngine::new(48_000.0, block);
            eng.set_external_instances(true);
            eng.adopt(vec![PreparedInstance {
                track: target,
                slot: 0,
                id: "clap:test.nan".into(),
                ch: 2,
                plugin: Box::new(Nan(plugin)),
                values: None,
            }]);
            let mut out = vec![vec![0.0; block]; 2];
            eng.render(&s, 0, block, &mut out);
            assert!(out.iter().flatten().all(|x| *x == 0.0));
            assert_eq!(eng.meters[&target].plugin_failures.count, 1);

            for b in [1, 2, 4] {
                if b == 4 {
                    // Reset retries the failed plugin once; the next block must drop its
                    // latency again, while keeping the healthy insert's 48-sample delay.
                    eng.reset();
                    eng.render(&s, (block * 3) as i64, block, &mut out);
                    assert_eq!(eng.meters[&target].plugin_failures.count, 2);
                }
                eng.render(&s, (block * b) as i64, block, &mut out);
                assert_eq!(eng.latency, 48, "{kind:?}, block {block}, pass {b}: only the healthy insert delays audio");
                for channel in &out {
                    assert_eq!(impulse_at(channel), vec![48], "{kind:?}, block {block}, pass {b}: no compensation for the failed insert");
                    assert!((channel[48] - 0.25).abs() < 1e-5);
                }
            }
        }
    }
}

#[test]
fn a_new_instance_replaces_a_matching_one_in_its_slot() {
    // The host removed and re-added the plugin, and both session updates reached the audio
    // thread in one go: the slot still holds the old instance (same id, same channels), but
    // the host made a new one and drives its editor. The new one must win, or the editor
    // talks to an instance that was retired ("the plugin is gone").
    let (mut s, t) = session_with_dc(0.5, 48_000);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.fake"));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let sets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let make = |blob: &[u8]| {
        let mut gain = soundcraft_dsp::create("gain").unwrap();
        gain.prepare(48_000.0, 512, 1);
        Box::new(Stateful { inner: gain, blob: blob.to_vec(), sets: Arc::clone(&sets) })
    };
    eng.adopt(vec![PreparedInstance { track: t, slot: 0, id: "clap:test.fake".into(), ch: 1, plugin: make(b"old"), values: None }]);
    render_block(&mut eng, &s, 0);
    assert!(eng.take_retired().is_empty());
    eng.adopt(vec![PreparedInstance { track: t, slot: 0, id: "clap:test.fake".into(), ch: 1, plugin: make(b"new"), values: None }]);
    render_block(&mut eng, &s, 512);
    let mut retired = eng.take_retired();
    assert_eq!(retired.len(), 1, "the old instance is retired");
    assert_eq!(retired[0].save_state(), Some(b"old".to_vec()), "the new instance stays");
}

/// The host was to give a slot a new instance of the plugin it runs (a state given on purpose)
/// and could not make one: the slot must not go on playing the old instance's settings.
#[test]
fn a_slot_whose_new_instance_could_not_be_made_stops_playing_the_old_one() {
    let (mut s, t) = session_with_dc(0.5, 48_000);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.fake"));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let sets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut gain = soundcraft_dsp::create("gain").unwrap();
    gain.prepare(48_000.0, 512, 1);
    let old = Box::new(Stateful { inner: gain, blob: b"old".to_vec(), sets });
    eng.adopt(vec![PreparedInstance { track: t, slot: 0, id: "clap:test.fake".into(), ch: 1, plugin: old, values: None }]);
    render_block(&mut eng, &s, 0);
    assert!(eng.take_retired().is_empty());
    eng.unload(vec![(t, 0)]);
    render_block(&mut eng, &s, 512);
    let retired = eng.take_retired();
    assert_eq!(retired.len(), 1, "the old instance is taken out of service");
    render_block(&mut eng, &s, 1024);
    assert!(eng.take_retired().is_empty(), "and nothing else after it");
}

/// A replacement queued before a later one failed doesn't take the slot: the failure unloads it too.
#[test]
fn a_failed_replacement_also_drops_an_earlier_one_still_waiting() {
    let (mut s, t) = session_with_dc(0.5, 48_000);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.fake"));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let instance = |blob: &[u8]| {
        let mut gain = soundcraft_dsp::create("gain").unwrap();
        gain.prepare(48_000.0, 512, 1);
        let sets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        PreparedInstance {
            track: t,
            slot: 0,
            id: "clap:test.fake".into(),
            ch: 1,
            plugin: Box::new(Stateful { inner: gain, blob: blob.to_vec(), sets }),
            values: None,
        }
    };
    eng.adopt(vec![instance(b"live")]);
    render_block(&mut eng, &s, 0);
    eng.adopt(vec![instance(b"queued")]);
    eng.unload(vec![(t, 0)]);
    render_block(&mut eng, &s, 512);
    assert_eq!(eng.take_retired().len(), 2, "neither the live instance nor the queued one plays on");
    render_block(&mut eng, &s, 1024);
    assert!(eng.take_retired().is_empty());
}

#[test]
fn stored_state_comes_first_then_session_params() {
    let (mut s, t) = session_with_dc(0.5, 48_000);
    let mut ins = Insert::new("vst3:00000000000000000000000000000001");
    ins.params.insert("gain".into(), -6.0);
    ins.set_state_bytes(b"stored");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    assert_eq!(instance_specs(&s)[0].state.as_deref(), Some(&b"stored"[..]));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let sets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fake = Stateful { inner: soundcraft_dsp::create("gain").unwrap(), blob: Vec::new(), sets: Arc::clone(&sets) };
    eng.adopt(vec![PreparedInstance {
        track: t,
        slot: 0,
        id: "vst3:00000000000000000000000000000001".into(),
        ch: 1,
        plugin: Box::new(fake),
        values: None,
    }]);
    render_block(&mut eng, &s, 0);
    assert_eq!(sets.load(std::sync::atomic::Ordering::Relaxed), 1, "session params apply once");
    render_block(&mut eng, &s, 512);
    assert_eq!(sets.load(std::sync::atomic::Ordering::Relaxed), 1);
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert("gain".into(), -12.0);
    render_block(&mut eng, &s, 1024);
    assert_eq!(sets.load(std::sync::atomic::Ordering::Relaxed), 2, "later session edits apply");
    // Offline (not external): third-party plugins are simply absent (tests never load real ones).
    let out = render_range(&s, Range::new(0, 1024), 512);
    assert!(out[0][100] > 0.3);
}

#[test]
fn clip_effects_gain_and_trim_automation_apply() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let cid = s.track(t).unwrap().clips()[0].id.0;
    s.edit.values.insert(format!("clip_fx.{cid}.gain"), -6.0);
    let out = render_range(&s, Range::new(0, 4800), 512);
    let expect = 0.5 * std::f32::consts::FRAC_1_SQRT_2 * db_to_gain(-6.0);
    assert!((out[0][2000] - expect).abs() < 0.01, "{}", out[0][2000]);
    s.edit.set_flag(&format!("clip_fx.bypass.{cid}"), true);
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert!((out[0][2000] - 0.5 * std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01);
    s.track_mut(t).unwrap().lane_mut(&AutoParam::Plugin { slot: u8::MAX, param: "trim".into() }).set_point(0, -12.0);
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert!(out[0][2000] < 0.2, "{}", out[0][2000]);
}

/// Changing a track's width leaves no channel without the clip effects.
#[test]
fn clip_effects_keep_the_first_filters_of_the_eq() {
    let x: Vec<f32> = (0..4096).map(|i| if i % 512 == 0 { 0.5 } else { 0.0 }).collect();
    let mut fx = crate::clips::ClipFx::new(48_000.0, 1);
    fx.configure([("eq.mid_gain", 12.0), ("eq.mid_freq", 9000.0)].into_iter());
    fx.reset();
    let mut clip = [x.clone()];
    fx.process(&mut clip, x.len());
    let mut plain = soundcraft_dsp::PlainEq7::new();
    plain.set_param("mid_gain", 12.0);
    plain.set_param("mid_freq", 9000.0);
    plain.prepare(48_000.0, 4096, 1);
    let mut want = [x.clone()];
    plain.process(&mut want, x.len());
    assert!(clip == want);
}

#[test]
fn clip_effects_cover_every_channel_after_a_track_gets_wider() {
    for (param, value) in [("eq.output_gain", 12.0), ("comp.makeup", 12.0)] {
        let (mut s, t) = session_with_dc(0.1, 9600);
        s.edit.click = false;
        let cid = s.track(t).unwrap().clips()[0].id.0;
        s.edit.values.insert(format!("clip_fx.{cid}.{param}"), value);
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.render(&s, 0, 512, &mut out);
        let track = s.track_mut(t).unwrap();
        track.format = ChannelFormat::Stereo;
        track.mixer.pan = Mixer::new(ChannelFormat::Stereo).pan;
        eng.render(&s, 512, 512, &mut out);
        let mut fresh = MixEngine::new(48_000.0, 512);
        let mut expect = vec![vec![0.0f32; 512]; 2];
        fresh.render(&s, 512, 512, &mut expect);
        assert_eq!(out, expect, "{param}: the wider track plays as it does in an engine that never saw it mono");
    }
}

#[test]
fn delay_compensation_aligns_latent_tracks() {
    let mut s = Session::default();
    let mut imp = vec![0.0f32; 48_000];
    imp[1000] = 1.0;
    s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![imp] })));
    let mut ids = Vec::new();
    for (pan, fx) in [(-1.0f32, true), (1.0, false)] {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "i", SourceId(900), 0, 0, 48_000));
        tr.mixer.pan = vec![pan];
        if fx {
            tr.mixer.inserts[0] = Some(Insert::new("maximizer"));
        }
        ids.push(t);
    }
    let argmax = |c: &[f32]| c.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).map(|(i, _)| i).unwrap();
    let lat = soundcraft_dsp::create("maximizer").unwrap().latency();
    assert!(lat > 0, "test needs a latent plugin");
    let out = render_range(&s, Range::new(0, 8000), 512);
    assert_eq!(argmax(&out[0]), argmax(&out[1]), "PDC should align L and R");
    s.edit.delay_compensation = false;
    let out = render_range(&s, Range::new(0, 8000), 512);
    assert_ne!(argmax(&out[0]), argmax(&out[1]));
}

/// A reset (stop, locate) must not leave the previous position's audio in the alignment delay.
#[test]
fn reset_clears_delay_compensation_history() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.edit.click = false;
    s.track_mut(t).unwrap().mixer.pan = vec![1.0];
    let latent = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    s.track_mut(latent).unwrap().mixer.inserts[0] = Some(comp);
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0f32; 512]; 2];
    for b in 0..9 {
        eng.render(&s, b * 512, 512, &mut out);
    }
    assert!(eng.latency > 0 && out[1][500] > 0.3, "the fixture plays through the alignment delay");
    eng.reset();
    eng.render(&s, 1_000_000, 512, &mut out);
    assert!(out.iter().flatten().all(|x| *x == 0.0), "old aligned audio after a reset");
}

/// Live input that delay compensation holds for an armed track is not played after the track
/// stops hearing it: neither when the option turns off while the engine keeps rendering, nor when
/// it turns on again after rendering paused ([`MixEngine::forget_live_input`]).
#[test]
fn delay_compensation_does_not_replay_input_after_monitoring_stops() {
    let mut s = Session::default();
    s.edit.click = false;
    let armed = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let tr = s.track_mut(armed).unwrap();
    tr.mixer.record_arm = true;
    tr.mixer.input = Route::Hardware("In 1".into());
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let latent = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    s.track_mut(latent).unwrap().mixer.inserts[0] = Some(comp);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.monitor_only = true;
    let mut out = vec![vec![0.0f32; 512]; 2];
    let monitor = |eng: &mut MixEngine, s: &Session, out: &mut Vec<Vec<f32>>| {
        eng.input = vec![vec![0.25; 512]];
        for _ in 0..4 {
            eng.render(s, 0, 512, out);
        }
    };
    monitor(&mut eng, &s, &mut out);
    assert!(eng.latency > 0 && out[0][500] > 0.1, "the input is heard through the alignment delay");
    // On to off, the engine still rendering (as for an armed instrument): silence at once.
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, false);
    eng.input = vec![vec![0.0; 512]];
    eng.render(&s, 0, 512, &mut out);
    assert!(out.iter().flatten().all(|x| x.abs() < 1e-6), "option off: the delayed input is not played out");
    // Off to on after rendering paused: the old input is not replayed ahead of the new.
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    monitor(&mut eng, &s, &mut out);
    eng.forget_live_input();
    eng.input = vec![vec![0.1; 512]];
    eng.render(&s, 0, 512, &mut out);
    assert!(out[0].iter().all(|x| *x < 0.1), "on again: none of the 0.25 heard before the pause");
    assert!(out[0][500] > 0.05, "and the fresh input is heard");
}

/// Delay compensation drops only live input, never clip audio: with the option on, an armed track
/// that plays its clips in the pre-roll of a punch keeps playing them without a gap when the
/// recording pass ends and playback goes on, and when the option turns off.
#[test]
fn delay_compensation_keeps_clip_audio_when_a_recording_pass_ends() {
    for turn_off in [false, true] {
        let (mut s, armed) = session_with_dc(0.5, 48_000);
        s.edit.click = false;
        let tr = s.track_mut(armed).unwrap();
        tr.mixer.record_arm = true;
        tr.mixer.input = Route::Hardware("In 1".into());
        s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
        let latent = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut comp = Insert::new("compressor");
        comp.params.insert("lookahead".into(), 5.0);
        s.track_mut(latent).unwrap().mixer.inserts[0] = Some(comp);
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.input = vec![vec![0.0; 512]];
        eng.recording = true;
        eng.punch = Some(Range::new(40_000, 44_000));
        let mut out = vec![vec![0.0f32; 512]; 2];
        for b in 0..4i64 {
            eng.render(&s, b * 512, 512, &mut out);
        }
        assert!(eng.latency > 0 && out[0][500] > 0.1, "the pre-roll plays the clip through the alignment delay");
        if turn_off {
            s.edit.set_flag(crate::MONITOR_ARMED_INPUT, false);
        } else {
            eng.recording = false;
        }
        eng.render(&s, 2048, 512, &mut out);
        let gap = out[0].iter().filter(|x| x.abs() < 0.1).count();
        assert_eq!(gap, 0, "option turned off: {turn_off}; {gap} frames of the clip were dropped");
    }
}

/// A reset (stop, locate) must clear the cached clip EQ/compressor history too.
#[test]
fn reset_clears_clip_effect_history() {
    // Compressor lookahead delay, then EQ high-pass filter state, each primed with DC.
    for (param, value) in [("comp.lookahead", 5.0), ("eq.hpf_on", 1.0)] {
        let (mut s, t) = session_with_dc(0.5, 9600);
        s.edit.click = false;
        let cid = s.track(t).unwrap().clips()[0].id.0;
        s.edit.values.insert(format!("clip_fx.{cid}.{param}"), value);
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut eng = MixEngine::new(48_000.0, 512);
        for b in 0..4 {
            eng.render(&s, b * 512, 512, &mut out);
        }
        eng.reset();
        eng.render(&s, 4096, 512, &mut out);
        let mut fresh = MixEngine::new(48_000.0, 512);
        let mut expect = vec![vec![0.0f32; 512]; 2];
        fresh.render(&s, 4096, 512, &mut expect);
        assert_eq!(out, expect, "{param}: clip effect state survived the reset");
    }
}

/// A clip-effect parameter that leaves the session (Undo of its first change) goes back to its
/// default in the running plugin, though another parameter of the same module is still set.
#[test]
fn a_clip_effect_parameter_that_leaves_the_session_returns_to_its_default() {
    for (kept, removed) in [(("eq.input_gain", -3.0), ("eq.output_gain", 12.0)), (("comp.ratio", 8.0), ("comp.makeup", 12.0))] {
        let (mut s, t) = session_with_dc(0.1, 9600);
        s.edit.click = false;
        let cid = s.track(t).unwrap().clips()[0].id.0;
        s.edit.values.insert(format!("clip_fx.{cid}.{}", kept.0), kept.1);
        s.edit.values.insert(format!("clip_fx.{cid}.{}", removed.0), removed.1);
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut out = vec![vec![0.0f32; 512]; 2];
        for b in 0..4 {
            eng.render(&s, b * 512, 512, &mut out);
        }
        s.edit.values.remove(&format!("clip_fx.{cid}.{}", removed.0));
        let mut fresh = MixEngine::new(48_000.0, 512);
        let mut expect = vec![vec![0.0f32; 512]; 2];
        fresh.render(&s, 2048, 512, &mut expect);
        assert!(expect[0][511] > 0.01 && out[0][511] > 1.5 * expect[0][511], "{}: the parameter should be heard", removed.0);
        eng.render(&s, 2048, 512, &mut out);
        // Only the values may differ from here on, not the filter history or the smoothing.
        eng.reset();
        fresh.reset();
        eng.render(&s, 4096, 512, &mut out);
        fresh.render(&s, 4096, 512, &mut expect);
        assert_eq!(out, expect, "{} kept its old value", removed.0);
    }
}

/// Clip effects that were all removed during playback start again like new ones when a parameter
/// comes back: neither the old values nor the audio they held is heard. The clip need not play
/// while they are gone.
#[test]
fn clip_effects_that_were_all_removed_start_again_like_new_ones() {
    let cases: [(&str, i64, fn(&mut soundcraft_model::Track, bool)); 4] = [
        ("the clip played", 2560, |_, _| {}),
        ("the playhead was past the clip", 9600, |_, _| {}),
        ("the track heard its input", 2560, |t, on| t.mixer.input_monitor = on),
        ("the track was inactive", 2560, |t, on| t.inactive = on),
    ];
    for (meanwhile, gone_at, switch) in cases {
        let (mut s, t) = session_with_dc(0.1, 9600);
        s.edit.click = false;
        let cid = s.track(t).unwrap().clips()[0].id.0;
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.render(&s, 0, 512, &mut out);
        let plain = out[0][511];
        s.edit.values.insert(format!("clip_fx.{cid}.comp.lookahead"), 5.0);
        s.edit.values.insert(format!("clip_fx.{cid}.comp.makeup"), 12.0);
        for b in 1..5 {
            eng.render(&s, b * 512, 512, &mut out);
        }
        assert!(out[0][511] > 1.5 * plain, "the effects should be heard");
        s.edit.values.retain(|k, _| !k.starts_with("clip_fx."));
        eng.input = vec![vec![0.0; 512]];
        switch(s.track_mut(t).unwrap(), true);
        eng.render(&s, gone_at, 512, &mut out);
        switch(s.track_mut(t).unwrap(), false);
        s.edit.values.insert(format!("clip_fx.{cid}.comp.lookahead"), 5.0);
        eng.render(&s, 3072, 512, &mut out);
        let mut fresh = MixEngine::new(48_000.0, 512);
        let mut expect = vec![vec![0.0f32; 512]; 2];
        fresh.render(&s, 3072, 512, &mut expect);
        assert!(expect[0][511] > 0.01, "the clip should sound");
        assert_eq!(out, expect, "the effects removed while {meanwhile} came back");
    }
}

fn impulse_at(ch: &[f32]) -> Vec<usize> {
    ch.iter().enumerate().filter(|(_, v)| v.abs() > 1e-4).map(|(i, _)| i).collect()
}

/// An aux insert's lookahead is part of the mix latency on the first block, not the block after.
#[test]
fn delay_compensation_aligns_an_aux_insert() {
    let mut s = Session::default();
    let n = 8192;
    let mut left = vec![0.0f32; n];
    for at in [0usize, 2048, 8000] {
        left[at] = 0.25;
    }
    s.pool.insert(SourceId(901), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![left.clone(), left] })));
    let bus = s.add_bus("Test Bus", ChannelFormat::Stereo);
    let source = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Source"));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Return"));
    let cid = s.new_clip_id();
    s.track_mut(source).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "impulses", SourceId(901), 0, 0, n as i64));
    s.track_mut(source).unwrap().mixer.output = Route::Bus(bus);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let render = |s: &Session, start: i64, end: i64| render_range(s, Range::new(start, end), 1024);
    let control = render(&s, 0, n as i64);
    assert_eq!(impulse_at(&control[0]), vec![0, 2048, 8000]);
    assert_eq!(impulse_at(&control[1]), impulse_at(&control[0]));

    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    comp.params.insert("ratio".into(), 1.0);
    s.track_mut(source).unwrap().mixer.inserts[0] = Some(comp.clone());
    let on_source = render(&s, 0, n as i64);
    assert_eq!(impulse_at(&on_source[0]), impulse_at(&control[0]));

    s.track_mut(source).unwrap().mixer.inserts[0] = None;
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(comp);
    let on_aux = render(&s, 0, n as i64);
    assert_eq!(impulse_at(&on_aux[0]), vec![0, 2048, 8000], "aux lookahead must stay inside the bounce");
    assert_eq!(impulse_at(&on_aux[1]), impulse_at(&on_aux[0]));
    assert!((on_aux[0][8000] - 0.25).abs() < 1e-3, "{}", on_aux[0][8000]);
    let partial = render(&s, 2048, 3072);
    assert_eq!(impulse_at(&partial[0]), vec![0]);

    s.track_mut(aux).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert("lookahead".into(), 0.0);
    let zero = render(&s, 0, n as i64);
    assert_eq!(impulse_at(&zero[0]), impulse_at(&control[0]));
}

/// A track routed straight to a named output and an aux returning onto the same output line up,
/// as they do on the main mix; with no aux latency nothing is delayed.
#[test]
fn delay_compensation_aligns_an_aux_return_on_a_named_output() {
    let mut s = Session::default();
    let n = 4096;
    let mut imp = vec![0.0f32; n];
    imp[1000] = 0.25;
    s.pool.insert(SourceId(902), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![imp] })));
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 2, format: ChannelFormat::Mono });
    let bus = s.add_bus("Cue Bus", ChannelFormat::Mono);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Cue Return"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(aux).unwrap().mixer.output = Route::Hardware("Cue".into());
    for output in [Route::Hardware("cue".into()), Route::Bus(bus)] {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "i", SourceId(902), 0, 0, n as i64));
        tr.mixer.output = output;
    }
    let cue = |s: &Session| {
        let mut mix = MixEngine::new(48_000.0, 512);
        mix.set_hardware_channels(4);
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut cue = Vec::new();
        for pos in (0..n).step_by(512) {
            mix.render(s, pos as i64, 512, &mut out);
            cue.extend_from_slice(&mix.hardware_output()[2][..512]);
        }
        cue
    };
    assert_eq!(impulse_at(&cue(&s)), vec![1000], "no aux latency: no extra delay");

    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    comp.params.insert("ratio".into(), 1.0);
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(comp);
    let latent = cue(&s);
    let at = impulse_at(&latent);
    assert_eq!(at.len(), 1, "the direct and aux signals must arrive together: {at:?}");
    assert!(at[0] > 1000);
    assert!(latent[at[0]] > 0.26, "both paths sum at one frame: {}", latent[at[0]]);
}

/// The overlap closure runs on every block: a chain of paths each overlapping the next, listed
/// from the far end, still takes one look at each path, not a pass per link (#1768 review).
#[test]
fn the_overlap_closure_looks_at_each_path_once() {
    use std::cell::Cell;
    let n = 512;
    // Path 0 is the main mix at [0, 2); path i (from 1) is stereo at channel n + 1 - i, so path n
    // at [1, 3) links to the main mix and each earlier path to the next.
    let range = |i: usize| if i == 0 { Some(0..2) } else { Some(n + 1 - i..n + 3 - i) };
    let looks = Cell::new(0usize);
    let mut paths = vec![0];
    crate::Overlaps::default().close(
        n + 1,
        |i| {
            looks.set(looks.get() + 1);
            range(i)
        },
        &mut paths,
    );
    paths.sort_unstable();
    assert_eq!(paths, (0..=n).collect::<Vec<_>>(), "the whole chain joins");
    assert!(looks.get() <= 2 * (n + 1), "{} range lookups for {} paths", looks.get(), n + 1);
    // Paths that only touch (end == start) share no channel; a path without a range links none.
    let range = |i: usize| [Some(0..2), Some(2..4), None, Some(1..3), Some(5..5)][i].clone();
    let mut paths = vec![0];
    crate::Overlaps::default().close(5, range, &mut paths);
    paths.sort_unstable();
    assert_eq!(paths, [0, 1, 3], "1 joins through 3");
    let mut paths = vec![1];
    crate::Overlaps::default().close(2, range, &mut paths);
    assert_eq!(paths, [1], "touching is not sharing");
    // An empty range inside a longer one shares no channel with it either way.
    let range = |i: usize| [Some(0..4), Some(2..2)][i].clone();
    for start in [0, 1] {
        let mut paths = vec![start];
        crate::Overlaps::default().close(2, range, &mut paths);
        assert_eq!(paths, [start], "an empty range links none");
    }
}

/// A track routed to a path that shares a physical channel with an aux-fed path waits for the aux
/// returns too, even through a chain of overlapping paths; with no aux latency nothing is delayed.
#[test]
fn delay_compensation_aligns_overlapping_named_outputs() {
    let mut s = Session::default();
    let n = 4096;
    let mut imp = vec![0.0f32; n];
    imp[1000] = 0.25;
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![imp] })));
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 2, format: ChannelFormat::Mono });
    s.outputs.push(soundcraft_model::OutputPath { name: "Wide".into(), first_channel: 2, format: ChannelFormat::Stereo });
    s.outputs.push(soundcraft_model::OutputPath { name: "Alias".into(), first_channel: 3, format: ChannelFormat::Mono });
    let bus = s.add_bus("Cue Bus", ChannelFormat::Mono);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Cue Return"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(aux).unwrap().mixer.output = Route::Hardware("Cue".into());
    for output in [Route::Hardware("Wide".into()), Route::Hardware("Alias".into()), Route::Bus(bus)] {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "i", SourceId(903), 0, 0, n as i64));
        tr.mixer.output = output;
    }
    // Channel 2 carries the aux return and the "Wide" track; channel 3 carries the "Wide" track
    // and the "Alias" track, which overlaps "Wide" only.
    let channels = |s: &Session| {
        let mut mix = MixEngine::new(48_000.0, 512);
        mix.set_hardware_channels(4);
        let mut out = vec![vec![0.0f32; 512]; 2];
        let (mut two, mut three) = (Vec::new(), Vec::new());
        for pos in (0..n).step_by(512) {
            mix.render(s, pos as i64, 512, &mut out);
            two.extend_from_slice(&mix.hardware_output()[2][..512]);
            three.extend_from_slice(&mix.hardware_output()[3][..512]);
        }
        (two, three)
    };
    let (two, three) = channels(&s);
    assert_eq!(impulse_at(&two), vec![1000], "no aux latency: no extra delay");
    assert_eq!(impulse_at(&three), vec![1000], "no aux latency: no extra delay");

    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    comp.params.insert("ratio".into(), 1.0);
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(comp);
    let (two, three) = channels(&s);
    let at = impulse_at(&two);
    assert_eq!(at.len(), 1, "the overlapping direct and aux signals must arrive together: {at:?}");
    assert!(at[0] > 1000);
    assert_eq!(impulse_at(&three), at, "a path chained through an overlap waits as well");
}

/// Tracks routed to `outputs` (one each) carrying an impulse at frame 1000 of a `n`-frame source.
fn impulse_tracks(s: &mut Session, n: usize, src: u64, outputs: Vec<Route>) {
    let mut imp = vec![0.0f32; n];
    imp[1000] = 0.25;
    s.pool.insert(SourceId(src), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![imp] })));
    for output in outputs {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "i", SourceId(src), 0, 0, n as i64));
        tr.mixer.output = output;
    }
}

/// Renders `n` frames on a device of `channels` outputs: the main mix's first channel, then each
/// physical channel.
fn render_device(s: &Session, n: usize, channels: usize) -> (Vec<f32>, Vec<Vec<f32>>) {
    let mut mix = MixEngine::new(48_000.0, 512);
    mix.set_hardware_channels(channels);
    let mut out = vec![vec![0.0f32; 512]; 2];
    let (mut main, mut physical) = (Vec::new(), vec![Vec::new(); channels]);
    for pos in (0..n).step_by(512) {
        mix.render(s, pos as i64, 512, &mut out);
        main.extend_from_slice(&out[0][..512]);
        for (dst, src) in physical.iter_mut().zip(mix.hardware_output()) {
            dst.extend_from_slice(&src[..512]);
        }
    }
    (main, physical)
}

fn lookahead() -> Insert {
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    comp.params.insert("ratio".into(), 1.0);
    comp
}

/// When the main mix's path does not fit the device, playback puts it on channel 0
/// ([`main_first_channel`]): a path on channel 0 then shares its channel and waits for the aux
/// returns as the main mix does.
#[test]
fn delay_compensation_uses_the_main_mix_channels_playback_uses() {
    let mut s = Session::default();
    let n = 4096;
    s.outputs[0].first_channel = 2;
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(lookahead());
    impulse_tracks(&mut s, n, 904, vec![Route::Main, Route::Hardware("Cue".into())]);
    assert_eq!(main_first_channel(&s, 2), 0);
    assert_eq!(main_first_channel(&s, 4), 2);

    let (main, physical) = render_device(&s, n, 2);
    let at = impulse_at(&main);
    assert_eq!(at.len(), 1, "{at:?}");
    assert!(at[0] > 1000);
    assert_eq!(impulse_at(&physical[0]), at, "the cue path shares channel 0 with the main mix");

    // On a device the main mix fits, it stays on channels 2-3 and the cue path does not wait.
    let (main, physical) = render_device(&s, n, 4);
    assert_eq!(impulse_at(&main), at);
    assert_eq!(impulse_at(&physical[0]), vec![1000]);
}

/// A path that does not fit the device plays nothing, so it links no paths: one that overlaps it
/// but not the main mix does not wait for the aux returns. Once it fits, it does.
#[test]
fn delay_compensation_skips_paths_that_do_not_fit_the_device() {
    let mut s = Session::default();
    let n = 4096;
    s.outputs.push(soundcraft_model::OutputPath { name: "Wide".into(), first_channel: 1, format: ChannelFormat::Surround51 });
    s.outputs.push(soundcraft_model::OutputPath { name: "Far".into(), first_channel: 3, format: ChannelFormat::Mono });
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(lookahead());
    impulse_tracks(&mut s, n, 906, vec![Route::Main, Route::Hardware("Far".into())]);

    // "Wide" (channels 1-6) does not fit 4 channels.
    let (main, physical) = render_device(&s, n, 4);
    let at = impulse_at(&main);
    assert_eq!(at.len(), 1, "{at:?}");
    assert!(at[0] > 1000);
    assert_eq!(impulse_at(&physical[3]), vec![1000], "no played path links the far path to the main mix");

    // On 8 channels "Wide" plays and shares channel 1 with the main mix and channel 3 with "Far".
    let (main, physical) = render_device(&s, n, 8);
    assert_eq!(impulse_at(&main), at);
    assert_eq!(impulse_at(&physical[3]), at, "a path chained through a played overlap waits");
}

/// A path that shares a channel with the main mix waits for the master faders' inserts too, both
/// for tracks and for an aux routed to it; a path apart from the main mix does not.
#[test]
fn delay_compensation_lines_paths_on_the_main_channels_up_with_master_inserts() {
    let mut s = Session::default();
    let n = 4096;
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
    s.outputs.push(soundcraft_model::OutputPath { name: "Far".into(), first_channel: 3, format: ChannelFormat::Mono });
    let bus = s.add_bus("Cue Bus", ChannelFormat::Mono);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Cue Return"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(aux).unwrap().mixer.output = Route::Hardware("Cue".into());
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    impulse_tracks(&mut s, n, 905, vec![Route::Main, Route::Hardware("Cue".into()), Route::Bus(bus), Route::Hardware("Far".into())]);

    let (main, physical) = render_device(&s, n, 4);
    assert_eq!(impulse_at(&main), vec![1000], "no master latency: no extra delay");
    assert_eq!(impulse_at(&physical[0]), vec![1000]);
    assert_eq!(impulse_at(&physical[3]), vec![1000]);

    s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
    let (main, physical) = render_device(&s, n, 4);
    let at = impulse_at(&main);
    assert_eq!(at.len(), 1, "{at:?}");
    assert!(at[0] > 1000);
    assert_eq!(impulse_at(&physical[0]), at, "the cue track and the cue return line up with the main mix");
    assert!(physical[0][at[0]] > 0.26, "both cue signals sum at one frame: {}", physical[0][at[0]]);
    assert_eq!(impulse_at(&physical[3]), vec![1000], "a path apart from the main mix does not wait");
}

/// Tracks carrying an impulse at frame 1000 with no output of their own, each sending at 0 dB to
/// one of `sends`; `pre` makes the sends pre-fader.
fn impulse_senders(s: &mut Session, n: usize, src: u64, sends: Vec<(Route, bool)>) {
    let before: Vec<TrackId> = s.tracks.iter().map(|t| t.id).collect();
    impulse_tracks(s, n, src, vec![Route::None; sends.len()]);
    let added = s.tracks.iter_mut().filter(|t| !before.contains(&t.id));
    for (t, (target, pre)) in added.zip(sends) {
        let mut send = soundcraft_model::SendSlot::new(target);
        send.level_db = 0.0;
        send.pre_fader = pre;
        t.mixer.sends[0] = Some(send);
    }
}

/// A send to an output path waits as a track output to that path does: dry sends to a cue path,
/// pre- and post-fader, stay in step with a latent aux returning onto it and with a track output
/// there. With no aux latency nothing waits.
#[test]
fn sends_to_an_output_path_line_up_with_an_aux_returning_there() {
    let mut s = Session::default();
    let n = 4096;
    s.outputs.push(soundcraft_model::OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Mono });
    let bus = s.add_bus("Verb Bus", ChannelFormat::Mono);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(aux).unwrap().mixer.output = Route::Hardware("Phones".into());
    let phones = Route::Hardware("phones".into());
    impulse_senders(&mut s, n, 907, vec![(phones.clone(), false), (phones.clone(), true), (Route::Bus(bus), false)]);
    impulse_tracks(&mut s, n, 907, vec![phones]);

    let (_, physical) = render_device(&s, n, 4);
    assert_eq!(impulse_at(&physical[2]), vec![1000], "no aux latency: no extra delay");
    let together = physical[2][1000];

    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(lookahead());
    let (_, physical) = render_device(&s, n, 4);
    let at = impulse_at(&physical[2]);
    assert_eq!(at.len(), 1, "the sends, the aux return and the track output must arrive together: {at:?}");
    assert!(at[0] > 1000);
    assert!((physical[2][at[0]] - together).abs() < 1e-3, "all four sum at one frame: {} vs {together}", physical[2][at[0]]);
}

/// A send to a path that shares the main mix's channels waits for the master faders' inserts as
/// the main mix does, and a send to the main path waits for the aux returns as a track output to
/// it does.
#[test]
fn sends_to_the_main_channels_line_up_with_the_main_mix() {
    let mut s = Session::default();
    let n = 4096;
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
    impulse_tracks(&mut s, n, 908, vec![Route::Main]);
    impulse_senders(&mut s, n, 908, vec![(Route::Hardware("Cue".into()), false)]);
    let (main, physical) = render_device(&s, n, 4);
    let at = impulse_at(&main);
    assert_eq!(at.len(), 1, "{at:?}");
    assert!(at[0] > 1000);
    assert_eq!(impulse_at(&physical[0]), at, "the send to the cue path lines up with the main mix");

    let mut s = Session::default();
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(lookahead());
    impulse_tracks(&mut s, n, 909, vec![Route::Main]);
    impulse_senders(&mut s, n, 909, vec![(Route::Main, false)]);
    let (main, _) = render_device(&s, n, 2);
    let at = impulse_at(&main);
    assert_eq!(at.len(), 1, "the send and the track output reach the main mix together: {at:?}");
    assert!(at[0] > 1000);
}

/// A named path bypasses Master. A later cue on the same speakers can therefore
/// hold Main back, but the Master insert must be counted exactly once.
#[test]
fn a_later_cue_aligns_main_on_both_shared_and_separate_channels() {
    let mut s = Session::default();
    let n = 4096;
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
    impulse_senders(&mut s, n, 911, vec![(Route::Main, false), (Route::Hardware("Cue".into()), true)]);
    let late = &mut s.tracks.last_mut().unwrap().mixer;
    late.inserts[0] = Some(lookahead());
    late.inserts[1] = Some(lookahead());
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
    let (main, physical) = render_device(&s, n, 4);
    assert_eq!(impulse_at(&main), [1480]);
    assert_eq!(impulse_at(&physical[0]), [1480]);
    let bounce = render_range(&s, Range::new(0, n as i64), 64);
    assert_eq!(impulse_at(&bounce[0]), [1000]);
    s.outputs[1].first_channel = 2;
    let (main, physical) = render_device(&s, n, 4);
    assert_eq!(impulse_at(&main), [1480]);
    assert_eq!(impulse_at(&physical[2]), [1480]);
}

#[test]
fn offline_renders_line_up_with_the_timeline_in_any_block_size() {
    let mut s = Session::default();
    let mut imp = vec![0.0f32; 48_000];
    imp[1000] = 1.0;
    s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![imp] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let bus = s.add_bus("Stem", ChannelFormat::Stereo);
    let cid = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "i", SourceId(900), 0, 0, 48_000));
    tr.mixer.inserts[0] = Some(Insert::new("maximizer"));
    let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
    send.level_db = 0.0;
    tr.mixer.sends[0] = Some(send);
    let latency = soundcraft_dsp::create("maximizer").unwrap().latency();
    assert!(latency > 16);
    for source in [None, Some(bus)] {
        for block in [16, 100, 512] {
            let mut got = Vec::new();
            let mut skipped = 0;
            let mut render = RangeRender::new(&s, source, Range::new(900, 2900), block);
            while let Some((chunk, n)) = render.next_block(&s) {
                assert!(n <= block);
                skipped += usize::from(n == 0);
                got.extend_from_slice(&chunk[0][..n]);
            }
            assert_eq!(got.len(), 2000, "{source:?} block {block}");
            assert_eq!(skipped, latency / block, "{source:?} block {block}");
            let peak = got.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).map(|(i, _)| i);
            assert_eq!(peak, Some(100), "{source:?} block {block}");
        }
    }
}

#[test]
fn a_plugins_bogus_latency_is_capped() {
    struct Latent(Box<dyn Plugin>);
    impl Plugin for Latent {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            self.0.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.0.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.0.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.0.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.0.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.0.process(io, frames);
        }
        fn latency(&self) -> usize {
            u32::MAX as usize
        }
    }
    let (mut s, t) = session_with_dc(0.5, 48_000);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    for track in [t, aux] {
        s.track_mut(track).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.latent"));
        let mut gain = soundcraft_dsp::create("gain").unwrap();
        gain.prepare(48_000.0, 512, 1);
        eng.adopt(vec![PreparedInstance { track, slot: 0, id: "clap:test.latent".into(), ch: 1, plugin: Box::new(Latent(gain)), values: None }]);
    }
    render_block(&mut eng, &s, 0);
    // The two capped inserts reach Main in parallel. Their latencies do not add.
    assert_eq!((eng.track_latency, eng.latency), (MAX_LATENCY, MAX_LATENCY));
    // Without a prepared graph each strip stage is capped separately.
    eng.set_path_pdc_controlled();
    eng.replace_path_pdc(None);
    render_block(&mut eng, &s, 512);
    assert_eq!((eng.track_latency, eng.latency), (MAX_LATENCY, 2 * MAX_LATENCY));
}

/// #4352: a track counts as late for the whole render when its plugin was over the limit for a part of it, and only when the
/// range asked for has it: the render goes on past the end by the latency.
#[test]
fn a_track_late_for_a_part_of_the_range_is_named_and_one_heard_only_after_it_is_not() {
    struct Shrinks {
        inner: Box<dyn Plugin>,
        played: usize,
    }
    impl Plugin for Shrinks {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            self.inner.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.inner.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.inner.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.inner.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.played += frames;
            self.inner.process(io, frames);
        }
        fn latency(&self) -> usize {
            // Over the limit until a part of the range is delivered.
            if self.played < MAX_LATENCY + 24_000 { MAX_LATENCY + 500 } else { 0 }
        }
    }
    let (mut s, t) = session_with_dc(0.5, 48_000);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("test.shrinks"));
    instances::register_test_plugin("test.shrinks", || Box::new(Shrinks { inner: soundcraft_dsp::create("gain").unwrap(), played: 0 }));
    let late = |s: &Session| {
        let mut render = RangeRender::new(s, None, Range::new(0, 48_000), 16_384);
        while render.next_block(s).is_some() {}
        render.late_tracks(s)
    };
    assert_eq!(late(&s), [(t, 500)]);

    let mut volume = soundcraft_model::AutomationLane::new(AutoParam::Volume);
    volume.points = [(0, -144.0), (48_000, -144.0), (49_000, 0.0)].map(|(at, value)| soundcraft_model::AutomationPoint { at, value }).to_vec();
    s.track_mut(t).unwrap().automation.push(volume);
    assert_eq!(late(&s), []);
    instances::unregister_test_plugin("test.shrinks");
}

#[test]
fn a_hosted_instruments_latency_is_compensated() {
    // #1474: a synth that reports latency plays late. Its delay must count toward the mix
    // latency and align, the way an insert's does.
    struct LatentSynth {
        inner: Box<dyn Plugin>,
        n: usize,
        t: usize,
        pending: Option<usize>,
    }
    impl Plugin for LatentSynth {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            self.inner.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.inner.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.inner.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.inner.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn note_on(&mut self, offset: usize, _: u8, _: u8) {
            self.pending = Some(self.t + offset + self.n);
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            for c in io.iter_mut() {
                for (i, x) in c.iter_mut().take(frames).enumerate() {
                    *x = if Some(self.t + i) == self.pending { 0.25 } else { 0.0 };
                }
            }
            self.t += frames;
        }
        fn latency(&self) -> usize {
            self.n
        }
    }
    use soundcraft_midi::{Note, Sequence};
    let n = 500;
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let audio = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut click = vec![0.0f32; 48_000];
    click[24_000] = 0.25;
    s.pool.insert(SourceId(1474), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![click.clone(), click] })));
    let cid = s.new_clip_id();
    s.track_mut(audio).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "click", SourceId(1474), 0, 0, 48_000));
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 960, length: 240 });
    let mcid = s.new_clip_id();
    s.track_mut(inst).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(mcid, "note", 0, 48_000, seq));
    s.track_mut(inst).unwrap().instrument = Some(Insert::new("clap:test.latent"));
    let mut eng = MixEngine::new(48_000.0, 1024);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance {
        track: inst,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.latent".into(),
        ch: 2,
        plugin: Box::new(LatentSynth { inner: soundcraft_dsp::create("gain").unwrap(), n, t: 0, pending: None }),
        values: None,
    }]);
    let mut out = vec![vec![0.0; 1024]; 2];
    let mut rendered = Vec::new();
    for b in 0..48 {
        eng.render(&s, b * 1024, 1024, &mut out);
        rendered.extend_from_slice(&out[0]);
    }
    assert_eq!(eng.latency, n, "the hosted instrument's latency is part of the mix latency");
    let impulses: Vec<_> = rendered.iter().enumerate().filter(|(_, v)| v.abs() > 1e-6).map(|(i, _)| i).collect();
    assert_eq!(impulses, vec![24_000 + n], "both the audio click and instrument impulse align");
    assert!((rendered[24_000 + n] - 0.5).abs() < 1e-6, "the aligned impulses add, neither is missing");
}

#[test]
fn input_monitoring_replaces_clips() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.track_mut(t).unwrap().mixer.input = Route::Hardware("In 1".into());
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.input = vec![vec![0.25; 512]];
    let mut out = vec![vec![0.0; 512]; 2];
    // Not monitored: the clip plays.
    eng.render(&s, 0, 512, &mut out);
    assert!((out[0][100] - 0.5 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
    // Monitored: the input replaces it, and it still sounds when stopped.
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    eng.render(&s, 512, 512, &mut out);
    assert!((out[0][100] - 0.25 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3, "{}", out[0][100]);
    eng.monitor_only = true;
    eng.render(&s, 1024, 512, &mut out);
    assert!(out[0][100] > 0.1);
    s.track_mut(t).unwrap().mixer.input_monitor = false;
    eng.render(&s, 1024, 512, &mut out);
    assert!(out[0][100].abs() < 1e-6, "stopped, unmonitored: silence");
}

/// Issue #42: record-enable alone never monitors the input (no feedback through the output);
/// only the input-monitor switch does.
#[test]
fn record_arm_alone_does_not_monitor_input() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.track_mut(t).unwrap().mixer.record_arm = true;
    s.track_mut(t).unwrap().mixer.input = Route::Hardware("In 1".into());
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.input = vec![vec![0.25; 512]];
    let mut out = vec![vec![0.0; 512]; 2];
    let clip = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    // Stopped and armed: silence, the input is not heard.
    eng.monitor_only = true;
    eng.render(&s, 0, 512, &mut out);
    assert!(out[0][100].abs() < 1e-6, "stopped, armed: {}", out[0][100]);
    // Recording and armed: silent, neither the take it replaces nor the input.
    eng.monitor_only = false;
    eng.recording = true;
    eng.render(&s, 0, 512, &mut out);
    assert!(out[0][100].abs() < 1e-6, "recording, armed: {}", out[0][100]);
    // Playing back after the take, still armed and unmuted: the clips play.
    eng.recording = false;
    eng.render(&s, 512, 512, &mut out);
    assert!((out[0][100] - clip).abs() < 1e-3, "playback, armed: {}", out[0][100]);
    // The input-monitor switch alone turns monitoring on, while recording too.
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    eng.recording = true;
    eng.render(&s, 1024, 512, &mut out);
    assert!((out[0][100] - 0.25 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3, "recording, monitored: {}", out[0][100]);
}

/// With Options > Monitor Input on Record-Enabled Tracks off, a recording pass with no punch range
/// leaves a clean hole on an armed track: every sample is silent, neither the clip under it (the
/// take it replaces) nor the input, which is only captured (#42). An unarmed track beside it keeps
/// playing its clip, and the armed one plays its clip again once the pass ends.
#[test]
fn a_recording_pass_with_the_option_off_silences_the_armed_track() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.edit.click = false;
    s.track_mut(t).unwrap().mixer.input = Route::Hardware("In 1".into());
    s.track_mut(t).unwrap().mixer.record_arm = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.input = vec![vec![0.25; 512]];
    eng.recording = true;
    let clip = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    let mut out = vec![vec![0.0; 512]; 2];
    for b in 0..3i64 {
        eng.render(&s, b * 512, 512, &mut out);
        assert!(out[0].iter().all(|x| x.abs() < 1e-6), "block {b} of the pass: {:?}", out[0].iter().find(|x| x.abs() >= 1e-6));
    }
    s.track_mut(t).unwrap().mixer.record_arm = false;
    eng.render(&s, 1536, 512, &mut out);
    assert!(out[0].iter().all(|x| (x - clip).abs() < 1e-3), "unarmed while recording: the clip plays");
    s.track_mut(t).unwrap().mixer.record_arm = true;
    eng.recording = false;
    eng.render(&s, 2048, 512, &mut out);
    assert!(out[0].iter().all(|x| (x - clip).abs() < 1e-3), "armed, pass over: the clip plays");
}

/// With Options > Monitor Input on Record-Enabled Tracks on, record-enable alone makes the input
/// heard while stopped and while recording, as it did before #42; playing back still plays the clips.
#[test]
fn the_armed_input_option_monitors_record_enabled_tracks() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.track_mut(t).unwrap().mixer.record_arm = true;
    s.track_mut(t).unwrap().mixer.input = Route::Hardware("In 1".into());
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.input = vec![vec![0.25; 512]];
    let mut out = vec![vec![0.0; 512]; 2];
    let input = 0.25 * std::f32::consts::FRAC_1_SQRT_2;
    let clip = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    eng.monitor_only = true;
    eng.render(&s, 0, 512, &mut out);
    assert!((out[0][100] - input).abs() < 1e-3, "stopped, armed: {}", out[0][100]);
    eng.monitor_only = false;
    eng.recording = true;
    eng.render(&s, 0, 512, &mut out);
    assert!((out[0][100] - input).abs() < 1e-3, "recording, armed: {}", out[0][100]);
    eng.recording = false;
    eng.render(&s, 512, 512, &mut out);
    assert!((out[0][100] - clip).abs() < 1e-3, "playback, armed: {}", out[0][100]);
}

/// A track whose input is "no input" (`Route::None`) hears nothing, not hardware input 1.
#[test]
fn a_track_with_no_input_monitors_nothing() {
    let (mut s, t) = session_with_dc(0.0, 4800);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.input = vec![vec![0.25; 512], vec![0.5; 512]];
    eng.monitor_only = true;
    let mut out = vec![vec![0.0; 512]; 2];
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    s.track_mut(t).unwrap().mixer.input = Route::None;
    eng.render(&s, 0, 512, &mut out);
    assert!(out.iter().all(|c| c.iter().all(|x| *x == 0.0)), "no input: silence, not In 1");
    s.track_mut(t).unwrap().mixer.input = Route::Hardware("In 2".into());
    eng.render(&s, 512, 512, &mut out);
    assert!((out[0][100] - 0.5 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3, "In 2 is heard: {}", out[0][100]);
}

/// An aux or folder whose input is a hardware input plays it, stopped or not, without a monitor or record button (#1960):
/// a stereo one from the channel its input names and the next, a mono one from that channel alone.
#[test]
fn an_aux_or_folder_plays_its_hardware_input() {
    let pan = std::f32::consts::FRAC_1_SQRT_2;
    for kind in [TrackKind::Aux, TrackKind::Folder] {
        for (format, want) in [(ChannelFormat::Stereo, [0.3, 0.4]), (ChannelFormat::Mono, [0.3 * pan, 0.3 * pan])] {
            let mut s = Session::default();
            s.edit.click = false;
            let t = s.add_track(kind, format, None);
            // A script can write the name with spaces around the numbers.
            for name in ["In 3", "In 3 ", "In 3 - 4"] {
                s.track_mut(t).unwrap().mixer.input = Route::Hardware(name.into());
                let mut eng = MixEngine::new(48_000.0, 512);
                eng.input = [0.1, 0.2, 0.3, 0.4].iter().map(|x| vec![*x; 512]).collect();
                let mut out = vec![vec![0.0; 512]; 2];
                for stopped in [true, false] {
                    eng.monitor_only = stopped;
                    eng.render(&s, 0, 512, &mut out);
                    let got = [out[0][100], out[1][100]];
                    assert!(got.iter().zip(&want).all(|(a, b)| (a - b).abs() < 1e-3), "{kind:?} {format:?} on {name:?}, stopped {stopped}: {got:?}");
                }
            }
        }
    }
}

/// A session or a command can give an aux or folder a hardware name that is no audio input, such as a MIDI input's.
#[test]
fn an_aux_or_folder_on_a_name_that_is_no_audio_input_plays_nothing() {
    for kind in [TrackKind::Aux, TrackKind::Folder] {
        for name in ["MIDI:1:*", "Mic", "3 mic", "In 3 mic", "In 3-x"] {
            let mut s = Session::default();
            s.edit.click = false;
            let t = s.add_track(kind, ChannelFormat::Stereo, None);
            s.track_mut(t).unwrap().mixer.input = Route::Hardware(name.into());
            let mut eng = MixEngine::new(48_000.0, 512);
            eng.input = vec![vec![0.5; 512]; 2];
            let mut out = vec![vec![0.0; 512]; 2];
            eng.render(&s, 0, 512, &mut out);
            assert!(out.iter().flatten().all(|x| *x == 0.0) && !hears_audio_input(&s), "{kind:?} on {name}");
        }
    }
}

/// Live input that delay compensation holds for an aux is heard without gaps while the aux hears it, and is not
/// played once the aux has another input.
#[test]
fn an_aux_given_another_input_does_not_play_out_the_old_one() {
    let mut s = Session::default();
    s.edit.click = false;
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Hardware("In 1".into());
    let latent = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    s.track_mut(latent).unwrap().mixer.inserts[0] = Some(comp);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.monitor_only = true;
    eng.input = vec![vec![0.25; 512]; 2];
    let mut out = vec![vec![0.0f32; 512]; 2];
    for _ in 0..4 {
        eng.render(&s, 0, 512, &mut out);
    }
    assert!(eng.latency > 0 && out[0].iter().all(|x| *x > 0.2), "the input is heard through the alignment delay");
    s.track_mut(aux).unwrap().mixer.input = Route::None;
    eng.render(&s, 0, 512, &mut out);
    assert!(out.iter().flatten().all(|x| x.abs() < 1e-6), "the delayed input is not played out");
}

#[test]
fn a_punch_plays_the_clips_in_the_pre_and_post_roll() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.track_mut(t).unwrap().mixer.input = Route::Hardware("In 1".into());
    s.track_mut(t).unwrap().mixer.record_arm = true;
    // Armed tracks hear their input in a punch only with the option on (#42).
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.input = vec![vec![0.25; 512]];
    eng.recording = true;
    eng.punch = Some(Range::new(1024, 2048));
    let mut out = vec![vec![0.0; 512]; 2];
    let pan = std::f32::consts::FRAC_1_SQRT_2;
    for (pos, want, what) in [(0, 0.5, "pre-roll: the clip"), (1024, 0.25, "punched in: the input"), (2048, 0.5, "post-roll: the clip")] {
        eng.render(&s, pos, 512, &mut out);
        assert!((out[0][100] - want * pan).abs() < 1e-3, "{what}: {}", out[0][100]);
    }
    // No punch range: the input for the whole recording, as before.
    eng.punch = None;
    eng.render(&s, 0, 512, &mut out);
    assert!((out[0][100] - 0.25 * pan).abs() < 1e-3, "{}", out[0][100]);
    // Input monitoring hears the input outside the range too.
    eng.punch = Some(Range::new(1024, 2048));
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    eng.render(&s, 0, 512, &mut out);
    assert!((out[0][100] - 0.25 * pan).abs() < 1e-3, "{}", out[0][100]);
}

/// The punch edges need not fall on a block boundary: the input starts and stops at its samples,
/// and each sample of the punch is the input's sample at the same time.
#[test]
fn a_punch_switches_to_the_input_at_its_samples() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.edit.click = false;
    s.track_mut(t).unwrap().mixer.input = Route::Hardware("In 1".into());
    s.track_mut(t).unwrap().mixer.record_arm = true;
    // Armed tracks hear their input in a punch only with the option on (#42).
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.recording = true;
    let punch = Range::new(700, 1300);
    eng.punch = Some(punch);
    // A ramp: no two input samples of a block are alike, and none is the clip's level.
    let input_at = |at: i64| 0.1 + at as f32 / 8192.0;
    let mut out = vec![vec![0.0; 512]; 2];
    let mut pan = 0.0;
    for b in 0..4i64 {
        eng.input = vec![(0..512).map(|i| input_at(b * 512 + i)).collect()];
        eng.render(&s, b * 512, 512, &mut out);
        if b == 0 {
            // The track's gain into the left side, from the clip before the punch.
            pan = out[0][0] / 0.5;
        }
        for (i, x) in out[0].iter().enumerate() {
            let at = b * 512 + i as i64;
            let want = if punch.contains(at) { input_at(at) } else { 0.5 };
            assert!((x - want * pan).abs() < 1e-5, "sample {at}: {x}, want {}", want * pan);
        }
    }
}

/// With Options > Monitor Input on Record-Enabled Tracks off (the default), an armed track is
/// silent inside the punch (neither the take it replaces nor its input, which is only captured)
/// and plays its clip in the pre- and post-roll (#42).
#[test]
fn a_punch_with_the_option_off_is_silent_inside_and_plays_the_clip_around_it() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.edit.click = false;
    s.track_mut(t).unwrap().mixer.input = Route::Hardware("In 1".into());
    s.track_mut(t).unwrap().mixer.record_arm = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.input = vec![vec![0.25; 512]];
    eng.recording = true;
    let punch = Range::new(700, 1300);
    eng.punch = Some(punch);
    let clip = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    let mut out = vec![vec![0.0; 512]; 2];
    for b in 0..4i64 {
        eng.render(&s, b * 512, 512, &mut out);
        for (i, x) in out[0].iter().enumerate() {
            let at = b * 512 + i as i64;
            if punch.contains(at) {
                assert!(x.abs() < 1e-6, "sample {at}, inside the punch: {x}, want silence");
            } else {
                assert!((x - clip).abs() < 1e-3, "sample {at}, outside the punch: {x}, want the clip's {clip}");
            }
        }
    }
}

/// A punch replaces the source, not the effects: with the option off the armed track's clip is
/// silenced inside the punch, but its inserts keep running, so a reverb fed by the pre-roll rings
/// out into the punch and decays naturally. Inside the punch the output is the same as a clip that
/// ends where the punch starts.
#[test]
fn a_punch_lets_insert_tails_from_the_pre_roll_decay() {
    let render = |clip_frames: usize| {
        let (mut s, t) = session_with_dc(0.5, clip_frames);
        s.edit.click = false;
        let tr = s.track_mut(t).unwrap();
        tr.mixer.input = Route::Hardware("In 1".into());
        tr.mixer.record_arm = true;
        tr.mixer.inserts[0] = Some(Insert::new("room_reverb"));
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.input = vec![vec![0.0; 512]];
        eng.recording = true;
        eng.punch = Some(Range::new(2048, 4096));
        let mut out = vec![vec![0.0; 512]; 2];
        let mut punched = Vec::new();
        for b in 0..8i64 {
            eng.render(&s, b * 512, 512, &mut out);
            if (4..8).contains(&b) {
                punched.extend_from_slice(&out[0]);
            }
        }
        punched
    };
    let long = render(4800);
    let ends_at_punch = render(2048);
    assert!(long.iter().take(512).any(|x| x.abs() > 1e-4), "the reverb tail rings into the punch");
    for (i, (a, b)) in long.iter().zip(&ends_at_punch).enumerate() {
        assert!((a - b).abs() < 1e-6, "punch sample {i}: {a}, but {b} with the clip ending at the punch: the source is heard");
    }
}

/// An armed track with no input route is silent inside the punch, though the device has input
/// and the track has a clip there, and plays its clip around it.
#[test]
fn a_punch_on_a_track_with_no_input_is_silent() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.edit.click = false;
    s.track_mut(t).unwrap().mixer.input = Route::None;
    s.track_mut(t).unwrap().mixer.record_arm = true;
    // Armed tracks hear their input in a punch only with the option on (#42).
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.input = vec![vec![0.25; 512]];
    eng.recording = true;
    let punch = Range::new(700, 1300);
    eng.punch = Some(punch);
    let pan = std::f32::consts::FRAC_1_SQRT_2;
    let mut out = vec![vec![0.0; 512]; 2];
    for b in 0..4i64 {
        eng.render(&s, b * 512, 512, &mut out);
        for (i, x) in out[0].iter().enumerate() {
            let at = b * 512 + i as i64;
            let want = if punch.contains(at) { 0.0 } else { 0.5 * pan };
            assert!((x - want).abs() < 1e-3, "sample {at}: {x}, want {want}");
        }
    }
}

/// With no input buffer at all (no input device), an armed track is still silent inside the punch:
/// the take it replaces is never heard there.
#[test]
fn a_punch_with_no_input_device_is_silent() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.edit.click = false;
    s.track_mut(t).unwrap().mixer.record_arm = true;
    // Armed tracks hear their input in a punch only with the option on (#42).
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.recording = true;
    let punch = Range::new(700, 1300);
    eng.punch = Some(punch);
    let mut out = vec![vec![0.0; 512]; 2];
    for b in 0..4i64 {
        eng.render(&s, b * 512, 512, &mut out);
        for (i, x) in out[0].iter().enumerate() {
            let at = b * 512 + i as i64;
            if punch.contains(at) {
                assert!(x.abs() < 1e-6, "sample {at} in the punch: {x}");
            } else {
                assert!(x.abs() > 0.1, "sample {at} outside the punch plays the clip: {x}");
            }
        }
    }
}

/// An input number near the top of `usize` (the routing command takes any): the channels past it
/// are silence in the punch, not an overflow.
#[test]
fn a_punch_from_an_absurd_input_number_does_not_overflow() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.edit.click = false;
    let tr = s.track_mut(t).unwrap();
    tr.format = ChannelFormat::Quad;
    tr.mixer.input = Route::Hardware("In 18446744073709551615".into());
    tr.mixer.record_arm = true;
    // Armed tracks hear their input in a punch only with the option on (#42).
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.input = vec![vec![0.25; 512]; 2];
    eng.recording = true;
    eng.punch = Some(Range::new(100, 400));
    let mut out = vec![vec![0.0; 512]; 2];
    eng.render(&s, 0, 512, &mut out);
    assert!(out.iter().flatten().all(|x| x.is_finite()));
}

/// A clip that spans the punch keeps its clip effects running under the input, so at the
/// punch-out it sounds as it would have had it played straight through.
#[test]
fn a_clip_comes_back_after_the_punch_with_its_effects_up_to_date() {
    let n = 4096usize;
    let mut s = Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let ramp: Vec<f32> = (0..n).map(|i| 0.5 * i as f32 / n as f32).collect();
    s.pool.insert(SourceId(902), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp] })));
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "ramp", SourceId(902), 0, 0, n as i64));
    s.edit.values.insert(format!("clip_fx.{}.comp.lookahead", cid.0), 5.0);
    s.track_mut(t).unwrap().mixer.input = Route::Hardware("In 1".into());
    s.track_mut(t).unwrap().mixer.record_arm = true;
    // Armed tracks hear their input in a punch only with the option on (#42).
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let punch = Range::new(1024, 2048);
    let mut armed = MixEngine::new(48_000.0, 512);
    armed.input = vec![vec![0.0; 512]];
    armed.recording = true;
    armed.punch = Some(punch);
    let mut played = MixEngine::new(48_000.0, 512);
    let (mut a, mut p) = (vec![vec![0.0; 512]; 2], vec![vec![0.0; 512]; 2]);
    for b in 0..(n as i64 / 512) {
        armed.render(&s, b * 512, 512, &mut a);
        played.render(&s, b * 512, 512, &mut p);
        for i in 0..512 {
            let at = b * 512 + i as i64;
            if !punch.contains(at) {
                assert!((a[0][i] - p[0][i]).abs() < 1e-6, "sample {at}: {} after the punch, {} played through", a[0][i], p[0][i]);
            }
        }
    }
}

#[test]
fn direct_monitor_does_not_remove_the_tracks_latency_from_compensation() {
    let (mut session, track_id) = session_with_dc(0.5, 4_800);
    let track = session.track_mut(track_id).unwrap();
    track.mixer.record_arm = true;
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    track.mixer.inserts[0] = Some(comp);
    session.edit.set_flag("options.delay_compensation", true);
    session.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut mix = MixEngine::new(48_000.0, 512);
    mix.input = vec![vec![0.25; 512]];
    mix.recording = true;
    render_block(&mut mix, &session, 0);
    let latency = mix.track_latency;
    assert!(latency > 0);

    session.edit.set_flag("options.low_latency_monitoring", true);
    mix.direct_monitor_available = true;
    render_block(&mut mix, &session, 512);
    assert_eq!(mix.track_latency, latency);
}

/// A take is placed by when its singer heard the session. Handing the input to the interface and back while playing,
/// with plugins that delay the sound on the armed track, on a return and on the master, never moves the session.
#[test]
fn switching_low_latency_monitoring_does_not_move_what_is_played() {
    let mut s = Session::default();
    let (samples, clip) = ((0..8192u16).map(|i| f32::from(i % 97) / 200.0).collect::<Vec<_>>(), s.new_clip_id());
    s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![samples] })));
    let backing = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(backing).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "ramp", SourceId(900), 0, 0, 8192));
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    s.track_mut(backing).unwrap().mixer.sends[0] = Some(soundcraft_model::SendSlot::new(Route::Bus(bus)));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let vox = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let track = s.track_mut(vox).unwrap();
    (track.mixer.input, track.mixer.record_arm) = (Route::Hardware("In 1".into()), true);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    for (track, lookahead) in [(vox, 5.0), (aux, 3.0), (master, 2.0)] {
        let mut comp = Insert::new("compressor");
        comp.params.extend([("lookahead".into(), lookahead), ("ratio".into(), 1.0)]);
        s.track_mut(track).unwrap().mixer.inserts[0] = Some(comp);
    }
    s.edit.set_flag("options.delay_compensation", true);
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    // The singer is silent, so all that is heard is the session.
    let play = |punch: Option<Range>, on: fn(i64) -> bool| {
        let mut s = s.clone();
        let mut eng = MixEngine::new(48_000.0, 512);
        (eng.direct_monitor_available, eng.recording, eng.punch, eng.input) = (true, true, punch, vec![vec![0.0; 512]]);
        let mut heard = Vec::new();
        for b in 0..16 {
            s.edit.set_flag("options.low_latency_monitoring", on(b));
            let mut out = vec![vec![0.0; 512]; 2];
            eng.render(&s, b * 512, 512, &mut out);
            heard.extend_from_slice(&out[0]);
        }
        heard
    };
    for punch in [None, Some(Range::new(1000, 5000))] {
        let off = play(punch, |_| false);
        assert!(off.iter().any(|x| x.abs() > 0.1), "the session is heard");
        assert_eq!(play(punch, |_| true), off, "on, punch {punch:?}");
        assert_eq!(play(punch, |b| b % 5 > 2), off, "switched back and forth, punch {punch:?}");
    }
}

/// Back from direct monitoring, a lookahead insert does not replay input from before the hand-off.
#[test]
fn software_monitoring_resumes_without_input_from_before_direct_monitoring() {
    let mut s = Session::default();
    let live = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let track = s.track_mut(live).unwrap();
    track.mixer.input = Route::Hardware("In 1".into());
    track.mixer.record_arm = true;
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    comp.params.insert("ratio".into(), 1.0);
    track.mixer.inserts[0] = Some(comp);
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.direct_monitor_available = true;
    eng.recording = true;
    let mut out = vec![vec![0.0; 512]; 2];
    eng.input = vec![vec![0.25; 512]];
    eng.render(&s, 0, 512, &mut out);
    assert!(out[0][511].abs() > 0.1, "software monitoring through the lookahead");
    s.edit.set_flag("options.low_latency_monitoring", true);
    eng.render(&s, 512, 512, &mut out);
    assert_eq!(out[0][100], 0.0, "the interface monitors");
    s.edit.set_flag("options.low_latency_monitoring", false);
    eng.input = vec![vec![0.0; 512]];
    eng.render(&s, 1024, 512, &mut out);
    assert!(out.iter().all(|c| c.iter().all(|x| x.abs() < 1e-6)), "{:?}", out[0].iter().position(|x| x.abs() >= 1e-6));
}

/// Back from direct monitoring, a loud input is as compressed as before the hand-off, not loud until the compressor
/// has found its gain again.
#[test]
fn a_compressor_keeps_its_gain_while_the_interface_monitors() {
    let mut s = Session::default();
    let live = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let track = s.track_mut(live).unwrap();
    (track.mixer.input, track.mixer.record_arm) = (Route::Hardware("In 1".into()), true);
    let mut comp = Insert::new("compressor");
    comp.params.extend([("threshold".into(), -40.0), ("ratio".into(), 10.0), ("attack".into(), 50.0)]);
    track.mixer.inserts[0] = Some(comp);
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = MixEngine::new(48_000.0, 512);
    (eng.direct_monitor_available, eng.recording, eng.input) = (true, true, vec![vec![0.5; 512]]);
    let peak = |c: &[f32]| c.iter().fold(0.0f32, |p, x| p.max(x.abs()));
    let mut out = vec![vec![0.0; 512]; 2];
    eng.render(&s, 0, 512, &mut out);
    let open = peak(&out[0]);
    for b in 1..60 {
        eng.render(&s, b * 512, 512, &mut out);
    }
    let held = peak(&out[0]);
    assert!(held < open / 4.0, "{held} once compressed, {open} at first");
    s.edit.set_flag("options.low_latency_monitoring", true);
    for b in 60..70 {
        eng.render(&s, b * 512, 512, &mut out);
        assert_eq!(peak(&out[0]), 0.0, "the interface monitors");
    }
    s.edit.set_flag("options.low_latency_monitoring", false);
    eng.render(&s, 70 * 512, 512, &mut out);
    let back = peak(&out[0]);
    assert!(back > 0.0 && back < held * 1.1, "{back} on the way back, {held} before");
}

/// A fader or send turned down while the interface monitors is down when SoundCraft plays the input again: the
/// first block does not come from the old level.
#[test]
fn a_fader_moved_while_the_interface_monitors_does_not_start_from_its_old_level() {
    let mut s = Session::default();
    let bus = s.add_bus("Cue", ChannelFormat::Mono);
    let live = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let track = s.track_mut(live).unwrap();
    (track.mixer.input, track.mixer.input_monitor) = (Route::Hardware("In 1".into()), true);
    let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
    (send.level_db, send.pre_fader) = (0.0, true);
    track.mixer.sends[0] = Some(send);
    let mut eng = MixEngine::new(48_000.0, 512);
    (eng.direct_monitor_available, eng.monitor_only, eng.input) = (true, true, vec![vec![0.5; 512]]);
    let peak = |c: &[f32]| c.iter().fold(0.0f32, |p, x| p.max(x.abs()));
    let mut out = vec![vec![0.0; 512]; 2];
    let mut heard = |s: &Session| {
        eng.render(s, 0, 512, &mut out);
        [peak(&out[0]), peak(&eng.busses[&bus].buf[0])]
    };
    let up = heard(&s);
    assert!(up.iter().all(|x| *x > 0.1), "both are up");
    s.edit.set_flag("options.low_latency_monitoring", true);
    assert_eq!(heard(&s), [0.0; 2], "the interface monitors");
    let mixer = &mut s.track_mut(live).unwrap().mixer;
    mixer.volume_db = -40.0;
    mixer.sends[0].as_mut().unwrap().level_db = -40.0;
    heard(&s);
    s.edit.set_flag("options.low_latency_monitoring", false);
    let (first, then) = (heard(&s), heard(&s));
    assert!(first.iter().zip(&then).all(|(f, t)| *f > 0.0 && *f < t * 1.1), "{first:?} in the first block, {then:?} after it");
    assert!(then.iter().zip(&up).all(|(t, u)| *t < u / 50.0), "{then:?} with both down, {up:?} before");
}

#[test]
fn low_latency_monitoring_blocks_the_live_software_copy_and_sends() {
    let (mut s, backing) = session_with_dc(0.5, 4800);
    let live = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let bus = s.add_bus("Cue", ChannelFormat::Mono);
    let track = s.track_mut(live).unwrap();
    track.mixer.input = Route::Hardware("In 1".into());
    track.mixer.record_arm = true;
    let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
    send.pre_fader = true;
    send.level_db = 0.0;
    track.mixer.sends[0] = Some(send);
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    eng.render(&s, 0, 512, &mut out);
    let backing_only = out[0][100];
    eng.input = vec![vec![0.25; 512]];
    eng.recording = true;
    eng.render(&s, 0, 512, &mut out);
    let with_monitor = out[0][100];
    let with_send = eng.busses[&bus].buf[0][100];
    assert!(with_monitor > 0.5);
    assert!(with_send > 0.1);

    s.edit.set_flag("options.low_latency_monitoring", true);
    eng.render(&s, 512, 512, &mut out);
    assert!((out[0][100] - with_monitor).abs() < 1e-6, "an input without a direct-monitor path still uses software monitoring");
    eng.direct_monitor_available = true;
    s.track_mut(live).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.nan"));
    eng.set_external_instances(true);
    eng.adopt(nan(live, 0, 1));
    eng.render(&s, 512, 512, &mut out);
    assert_eq!(out[0][100], backing_only);
    assert_eq!(eng.busses[&bus].buf[0][100], 0.0);
    assert_eq!(eng.meters[&live].plugin_failures, PluginFailures::default());
    assert_eq!(eng.meters[&live].peak[0], 0.25);

    // Input Only also hands off monitoring without arming the track or rolling transport.
    let track = s.track_mut(live).unwrap();
    track.mixer.record_arm = false;
    track.mixer.input_monitor = true;
    eng.recording = false;
    eng.monitor_only = true;
    eng.render(&s, 1024, 512, &mut out);
    assert_eq!(out[0][100], 0.0);
    assert_eq!(eng.meters[&live].peak[0], 0.25);

    // Normal clip playback survives with the option on, including an armed track in Auto Input.
    s.track_mut(backing).unwrap().mixer.record_arm = true;
    eng.monitor_only = false;
    eng.render(&s, 1536, 512, &mut out);
    assert_eq!(out[0][100], backing_only);

    s.track_mut(live).unwrap().mixer.inserts[0] = None;
    s.edit.set_flag("options.low_latency_monitoring", false);
    eng.render(&s, 2048, 512, &mut out);
    assert!((out[0][100] - with_monitor).abs() < 1e-6);
    assert!((eng.busses[&bus].buf[0][100] - with_send).abs() < 1e-6);
}

/// In a punch the interface plays only what the punch covers: SoundCraft drops its own late copy there, to the
/// sample, and the clips around it stay.
#[test]
fn low_latency_monitoring_leaves_only_the_punch_to_the_interface() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let track = s.track_mut(t).unwrap();
    track.mixer.input = Route::Hardware("In 1".into());
    track.mixer.record_arm = true;
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    s.edit.set_flag("options.low_latency_monitoring", true);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.direct_monitor_available = true;
    eng.input = vec![vec![0.25; 512]];
    eng.recording = true;
    eng.punch = Some(Range::new(600, 1200));
    let mut out = vec![vec![0.0; 512]; 2];
    let mut heard = Vec::new();
    for b in 0..4 {
        eng.render(&s, b * 512, 512, &mut out);
        heard.extend_from_slice(&out[0]);
    }
    let clip = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    for (i, x) in heard.iter().enumerate() {
        let want = if (600..1200).contains(&i) { 0.0 } else { clip };
        assert!((x - want).abs() < 1e-3, "sample {i}: {x}, not {want}");
    }
}

/// While a punch records, the track's meter shows the input the interface plays, and not once the punch is over.
#[test]
fn low_latency_monitoring_keeps_the_input_meter_moving_in_a_punch() {
    let (mut s, t) = session_with_dc(0.0, 4800);
    let track = s.track_mut(t).unwrap();
    track.mixer.input = Route::Hardware("In 1".into());
    track.mixer.record_arm = true;
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    s.edit.set_flag("options.low_latency_monitoring", true);
    let levels = |direct| {
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.direct_monitor_available = direct;
        eng.input = vec![vec![0.25; 512]];
        eng.recording = true;
        eng.punch = Some(Range::new(600, 1200));
        let mut out = vec![vec![0.0; 512]; 2];
        [0, 1, 2, 3].map(|b| {
            eng.render(&s, b * 512, 512, &mut out);
            eng.meters[&t].peak[0] > 0.0
        })
    };
    assert_eq!(levels(true), [false, true, true, false]);
    assert_eq!(levels(true), levels(false));
}

/// An aux or folder that plays a hardware input does so with Low Latency Monitoring on too, also while it waits for a
/// slower aux: nobody records it, and the interface's own monitor mix doesn't replace its effects.
#[test]
fn low_latency_monitoring_leaves_an_aux_on_a_hardware_input_alone() {
    for kind in [TrackKind::Aux, TrackKind::Folder] {
        let mut s = Session::default();
        s.edit.click = false;
        let slow = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let mut comp = Insert::new("compressor");
        comp.params.extend([("lookahead".into(), 5.0), ("ratio".into(), 1.0)]);
        s.track_mut(slow).unwrap().mixer.inserts[0] = Some(comp);
        let live = s.add_track(kind, ChannelFormat::Mono, None);
        s.track_mut(live).unwrap().mixer.input = Route::Hardware("In 1".into());
        let play = |on: bool| {
            let mut s = s.clone();
            s.edit.set_flag("options.low_latency_monitoring", on);
            let mut eng = MixEngine::new(48_000.0, 512);
            (eng.direct_monitor_available, eng.input) = (true, vec![vec![0.25; 512]]);
            let mut out = vec![vec![0.0; 512]; 2];
            (0..4).for_each(|b| eng.render(&s, b * 512, 512, &mut out));
            out.swap_remove(0)
        };
        let (off, on) = (play(false), play(true));
        assert!(off.iter().all(|x| *x > 0.1), "{kind:?}: its input is heard");
        assert_eq!(on, off, "{kind:?}: {} of 512 samples are silent", on.iter().filter(|x| **x == 0.0).count());
    }
}

/// A track without an input has nothing the interface could play: what its inserts make is heard.
#[test]
fn low_latency_monitoring_keeps_a_generator_on_a_track_without_input() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Tone"));
    let track = s.track_mut(t).unwrap();
    track.mixer.input = Route::None;
    track.mixer.input_monitor = true;
    track.mixer.inserts[0] = Some(Insert::new("signal_generator"));
    s.edit.set_flag("options.low_latency_monitoring", true);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.direct_monitor_available = true;
    eng.input = vec![vec![0.0; 512]];
    eng.monitor_only = true;
    let mut out = vec![vec![0.0; 512]; 2];
    for _ in 0..4 {
        eng.render(&s, 0, 512, &mut out);
    }
    assert!(peak(&out[0]) > 0.0);
}

/// Low Latency Monitoring doesn't turn software monitoring of armed tracks back on: with Monitor Input on
/// Record-Enabled Tracks off, an armed track stays silent, with and without an interface that monitors.
#[test]
fn low_latency_monitoring_keeps_armed_tracks_silent_with_their_monitoring_off() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let track = s.track_mut(t).unwrap();
    track.mixer.input = Route::Hardware("In 1".into());
    track.mixer.record_arm = true;
    s.edit.set_flag("options.low_latency_monitoring", true);
    for direct in [false, true] {
        for recording in [false, true] {
            let mut eng = MixEngine::new(48_000.0, 512);
            eng.direct_monitor_available = direct;
            eng.input = vec![vec![0.25; 512]];
            (eng.recording, eng.monitor_only) = (recording, !recording);
            let mut out = vec![vec![0.0; 512]; 2];
            eng.render(&s, 0, 512, &mut out);
            assert!(out.iter().flatten().all(|x| *x == 0.0), "direct: {direct}, recording: {recording}");
        }
    }
}

#[test]
fn empty_session_is_silent() {
    let s = Session::default();
    let out = render_range(&s, Range::new(0, 1000), 128);
    assert!(out.iter().all(|c| c.iter().all(|x| *x == 0.0)));
}

#[test]
fn strip_workspace_keeps_its_allocation_between_blocks() {
    let mut s = Session::default();
    for _ in 0..6 {
        s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    }
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    eng.render(&s, 0, 512, &mut out);
    let capacity = eng.work.capacity();
    assert!(capacity >= 6);
    eng.render(&s, 512, 512, &mut out);
    assert_eq!(eng.work.capacity(), capacity);
}

/// The place of the buffers the engine and its strips, busses and meters render with.
pub(crate) fn places(eng: &MixEngine) -> Vec<(usize, usize)> {
    use crate::strip::place;
    let mut strips: Vec<_> = eng.strips.iter().collect();
    strips.sort_by_key(|(id, _)| **id);
    let mut busses: Vec<_> = eng.busses.iter().collect();
    busses.sort_by_key(|(id, _)| **id);
    let mut meters: Vec<_> = eng.meters.iter().collect();
    meters.sort_by_key(|(id, _)| **id);
    let mut out = vec![place(&eng.work), place(&eng.order), place(&eng.aux_fed), place(&eng.main), place(&eng.main_meter.peaks)];
    out.extend(eng.main.iter().map(place));
    out.extend(strips.iter().flat_map(|(_, st)| st.places()));
    out.extend(busses.iter().flat_map(|(_, b)| b.buf.iter().map(place)));
    out.extend(meters.iter().map(|(_, m)| place(&m.peaks)));
    out
}

/// Tracks, sends, an aux and a master with delay compensation, automation, a clip effect and an
/// instrument whose first notes come well into playback: once the first blocks are over, short ones
/// included, longer blocks, notes, a fader move and a reset leave the render buffers where they are.
#[test]
fn playback_keeps_its_render_buffers_where_they_are() {
    use soundcraft_midi::{Note, Sequence};
    let mut s = Session::default();
    let bus = s.add_bus("fx", ChannelFormat::Stereo);
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 96_000]] })));
    for i in 0..3 {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "x", SourceId(903), 0, 0, 96_000));
        let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
        send.pre_fader = i == 1;
        tr.mixer.sends[0] = Some(send);
        let lane = tr.lane_mut(&AutoParam::Volume);
        lane.set_point(0, 0.0);
        lane.set_point(48_000, -12.0);
        s.edit.values.insert(format!("clip_fx.{}.gain", cid.0), -6.0);
    }
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let cid = s.new_clip_id();
    let notes = (0..12).map(|i| Note { start: 960 + i, length: 480, pitch: 48 + i as u8, velocity: 100, channel: 0, release_velocity: 64 }).collect();
    let tr = s.track_mut(inst).unwrap();
    tr.instrument = Some(Insert::new("subtractive_synth"));
    tr.playlist_mut().unwrap().clips.push(Clip::midi(cid, "n", 0, 96_000, Sequence { notes, ..Default::default() }));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    for t in [s.tracks[0].id, aux, master] {
        let mut c = Insert::new("compressor");
        c.params.insert("lookahead".into(), 5.0);
        let tr = s.track_mut(t).unwrap();
        tr.mixer.inserts[0] = Some(c);
        tr.lane_mut(&AutoParam::Plugin { slot: 0, param: "threshold".into() }).set_point(0, -30.0);
    }
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.metronome = true;
    let mut out = vec![vec![0.0; 512]; 2];
    for b in 0..4 {
        eng.render(&s, b * 128, 128, &mut out);
    }
    let before = places(&eng);
    let mut most_held = 0;
    for b in 1..150 {
        if b == 20 {
            s.track_mut(master).unwrap().mixer.volume_db = -6.0;
            eng.adopt(Vec::new());
        }
        if b == 100 {
            eng.reset();
            assert_eq!(places(&eng), before, "a reset clears in place");
        }
        eng.render(&s, b * 512, 512, &mut out);
        most_held = most_held.max(eng.strips[&inst].held.held().iter().map(|notes| notes.count_ones() as usize).sum());
        assert_eq!(places(&eng), before, "block {b}");
    }
    assert_eq!(most_held, 12, "the notes sounded after the first blocks");
}

fn knob(s: &mut Session, param: &str, value: f32) {
    s.tracks[0].mixer.inserts[0].as_mut().unwrap().params.insert(param.into(), value);
}

/// In realtime use a strip has room for what an edit asks of it during playback: a knob and automation of a plugin
/// that had none, a first pre-fader send, and delay compensation for a plugin that got later.
#[test]
fn first_edits_of_a_track_need_no_new_buffers_in_realtime_use() {
    let mut s = Session::default();
    let bus = s.add_bus("fx", ChannelFormat::Stereo);
    let [a, b] = [(); 2].map(|()| s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None));
    s.track_mut(a).unwrap().mixer.inserts[0] = Some(Insert::new("compressor"));
    s.track_mut(b).unwrap().mixer.sends[0] = Some(soundcraft_model::SendSlot::new(Route::Bus(bus)));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let mut out = vec![vec![0.0; 512]; 2];
    let mut at = 0;
    let mut render = |eng: &mut MixEngine, s: &Session| {
        for _ in 0..4 {
            eng.render(s, at, 512, &mut out);
            at += 512;
        }
        places(eng)
    };
    let before = render(&mut eng, &s);
    let latency = eng.latency;
    let edits: [(&str, fn(&mut Session)); 4] = [
        ("a knob", |s| knob(s, "threshold", -30.0)),
        ("a lane", |s| s.tracks[0].lane_mut(&AutoParam::Plugin { slot: 0, param: "ratio".into() }).set_point(0, 3.0)),
        ("a pre-fader send", |s| s.tracks[1].mixer.sends[0].as_mut().unwrap().pre_fader = true),
        ("lookahead", |s| knob(s, "lookahead", 10.0)),
    ];
    for (what, edit) in edits {
        edit(&mut s);
        assert_eq!(render(&mut eng, &s), before, "{what}");
    }
    assert!(eng.latency > latency, "the mix waits for the lookahead");
}

/// A send to the main mix at 0 dB: a new one is silent.
fn audible_send() -> soundcraft_model::SendSlot {
    soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Main) }
}

/// Parts made ahead are the ones the engine would make itself: the same edits sound the same with and without them.
#[test]
fn parts_made_ahead_sound_like_the_engines_own() {
    let mut s = Session::default();
    let bus = s.add_bus("fx", ChannelFormat::Stereo);
    let noise = (0..96_000_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 16) as f32 / 65_536.0 - 0.5).collect();
    s.pool.insert(SourceId(904), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![noise] })));
    let add = |s: &mut Session| {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "x", SourceId(904), 0, 0, 96_000));
        t
    };
    let first = add(&mut s);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let mut engines = [(); 2].map(|()| {
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        eng
    });
    let mut maker = PartsMaker::default();
    let mut second = None;
    let third = add(&mut s);
    let clip = s.track(first).unwrap().clips()[0].id.0;
    let set = |s: &mut Session, param: &str, value: f64| {
        s.edit.values.insert(format!("clip_fx.{clip}.{param}"), value);
    };
    for step in 0..80_i64 {
        match step {
            10 => s.track_mut(first).unwrap().mixer.inserts[0] = Some(Insert::new("compressor")),
            // Sends that wait as a track output does: a first one, another next to it, in both widths below, and none.
            12 => s.track_mut(first).unwrap().mixer.sends[1] = Some(audible_send()),
            40 => s.track_mut(first).unwrap().mixer.sends[3] = Some(audible_send()),
            64 => s.track_mut(first).unwrap().mixer.sends[1] = None,
            68 => s.track_mut(first).unwrap().mixer.sends.truncate(2),
            74 => s.track_mut(first).unwrap().mixer.sends[1] = Some(audible_send()),
            15 => second = Some(add(&mut s)),
            20 => s.track_mut(first).unwrap().mixer.output = Route::Bus(bus),
            25 => s.track_mut(aux).unwrap().mixer.inserts[2] = Some(Insert::new("room_reverb")),
            35 => s.track_mut(first).unwrap().mixer.inserts[0] = Some(Insert::new("pitch_shifter")),
            45 => s.tracks.retain(|t| Some(t.id) != second),
            // Clip effects: a gain, an EQ next to it, a compressor, the EQ gone, all of them gone.
            50 => set(&mut s, "gain", -6.0),
            52 => set(&mut s, "eq.output_gain", 6.0),
            54 => set(&mut s, "comp.threshold", -30.0),
            56 => s.edit.values.retain(|k, _| !k.contains(".eq.")),
            // Another width, also of the clip's effects, while the track waits for a later one.
            58 => s.track_mut(first).unwrap().mixer.inserts[0] = None,
            60 => s.track_mut(third).unwrap().mixer.inserts[0] = Some(Insert::new("pitch_shifter")),
            62 => s.track_mut(first).unwrap().format = ChannelFormat::Mono,
            66 => s.track_mut(first).unwrap().format = ChannelFormat::Stereo,
            70 => s.edit.values.clear(),
            _ => {}
        }
        if let Some((parts, now)) = maker.parts(&s, 48_000.0, 512, &[], &[]) {
            assert!(engines[0].offer(parts).is_none());
            maker = now;
        }
        let [with, without] = [0, 1].map(|i| {
            let mut out = vec![vec![0.0; 512]; 2];
            engines[i].render(&s, step * 512, 512, &mut out);
            out
        });
        assert!(with.iter().flatten().any(|x| *x != 0.0));
        assert_eq!(with, without, "block {step}");
        engines[0].take_offered(&mut offers());
    }
    assert_eq!(engines[0].parts_made_here(), 0);
    assert!(engines[1].parts_made_here() > 0);
}

/// A track made wider and given another send, both before the next block: its first send, which waits for an aux, plays on
/// with the sound it holds.
#[test]
fn a_waiting_send_keeps_its_sound_when_two_edits_come_at_once() {
    check_waiting_send(false);
    check_waiting_send(true);
}

fn check_waiting_send(prepared: bool) {
    let mut s = Session::default();
    let noise = (0..48_000_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 16) as f32 / 65_536.0 - 0.5).collect();
    s.pool.insert(SourceId(907), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![noise] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let clip = Clip::audio(s.new_clip_id(), "x", SourceId(907), 0, 0, 48_000);
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
    s.track_mut(t).unwrap().mixer.sends[0] = Some(audible_send());
    let bus = s.add_bus("fx", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let aux = s.track_mut(aux).unwrap();
    aux.mixer.input = Route::Bus(bus);
    aux.mixer.inserts[0] = Some(Insert::new("pitch_shifter"));
    let mut wider = s.clone();
    wider.track_mut(t).unwrap().format = ChannelFormat::Stereo;
    let mut both = wider.clone();
    both.track_mut(t).unwrap().mixer.sends[1] = Some(audible_send());
    let [ahead, own] = [true, false].map(|ahead| {
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        if !prepared {
            // No published path plan: exercise the original send lines too.
            eng.set_path_pdc_controlled();
        }
        let mut maker = PartsMaker::default();
        let mut out = vec![vec![0.0; 512]; 2];
        for block in 0..13 {
            let sent = match block {
                0 => vec![&s],
                12 => vec![&wider, &both],
                _ => Vec::new(),
            };
            for s in sent.into_iter().filter(|_| ahead) {
                let (parts, now) = maker.parts(s, 48_000.0, 512, &[], &[]).unwrap();
                assert!(eng.offer(parts).is_none());
                maker = now;
            }
            eng.render(if block < 12 { &s } else { &both }, block * 512, 512, &mut out);
            eng.take_offered(&mut offers());
        }
        if prepared {
            assert!(eng.path_pdc_active);
            assert!(eng.path_pdc.as_ref().unwrap().send_waits(t, 0));
        } else {
            assert!(eng.strips[&t].send_extra[0].len > 0, "the send waits");
        }
        assert!(!ahead || eng.parts_made_here() == 0);
        out
    });
    assert_eq!(ahead, own);
}

/// A send that goes from the main mix to a bus while its track gets wider: the audio thread makes nothing for its line,
/// and back on the main mix it doesn't play what it held before.
#[test]
fn a_send_moved_to_a_bus_on_a_wider_track_takes_no_memory_and_forgets_its_sound() {
    check_wider_send(false);
    check_wider_send(true);
}

fn check_wider_send(prepared: bool) {
    let mut s = Session::default();
    s.pool.insert(SourceId(908), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 6_144]] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let clip = Clip::audio(s.new_clip_id(), "x", SourceId(908), 0, 0, 6_144);
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
    s.track_mut(t).unwrap().mixer.sends[0] = Some(audible_send());
    let bus = s.add_bus("fx", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let aux = s.track_mut(aux).unwrap();
    aux.mixer.input = Route::Bus(bus);
    aux.mixer.inserts[0] = Some(Insert::new("pitch_shifter"));
    let mut on_bus = s.clone();
    let track = on_bus.track_mut(t).unwrap();
    track.format = ChannelFormat::Stereo;
    track.mixer.sends[0] = Some(soundcraft_model::SendSlot { target: Route::Bus(bus), ..audible_send() });
    let mut back = on_bus.clone();
    back.track_mut(t).unwrap().mixer.sends[0] = Some(audible_send());
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    if !prepared {
        // No published path plan: exercise the original send lines too.
        eng.set_path_pdc_controlled();
    }
    let mut maker = PartsMaker::default();
    let mut out = vec![vec![0.0; 512]; 2];
    let mut rings = Vec::new();
    // The clip ends as the send moves, and all the rest has rung out by the time it moves back.
    for block in 0..60 {
        let now = match block {
            0..12 => &s,
            12..40 => &on_bus,
            _ => &back,
        };
        if [0, 12, 40].contains(&block) {
            let (parts, next) = maker.parts(now, 48_000.0, 512, &[], &[]).unwrap();
            assert!(eng.offer(parts).is_none());
            maker = next;
        }
        eng.render(now, block * 512, 512, &mut out);
        eng.take_offered(&mut offers());
        let line = &eng.strips[&t].send_extra[0];
        let places: Vec<_> = line.bufs.iter().map(crate::strip::place).collect();
        match block {
            11 => {
                if prepared {
                    assert!(eng.path_pdc_active);
                    assert!(eng.path_pdc.as_ref().unwrap().send_waits(t, 0));
                } else {
                    assert!(line.len > 0, "the send waits");
                }
                rings = places;
            }
            12 => assert_eq!(places, rings, "nothing is made for a send that doesn't wait"),
            40.. => assert!(out.iter().flatten().all(|x| x.abs() < 1e-3), "old sound in block {block}"),
            _ => {}
        }
    }
    assert_eq!(eng.parts_made_here(), 0);
}

/// Edits that are taken back before the audio thread sees them change nothing, also not what a clip's effects are in the
/// middle of.
#[test]
fn an_edit_taken_back_within_a_block_leaves_the_clip_effects_playing() {
    type Edit = fn(&mut Session, TrackId);
    let edits: [(&str, Edit); 4] = [
        ("another width", |s, t| s.track_mut(t).unwrap().format = ChannelFormat::Stereo),
        ("no effects", |s, _| s.edit.values.clear()),
        ("no clip", |s, t| s.track_mut(t).unwrap().playlist_mut().unwrap().clips.clear()),
        ("no track", |s, t| s.tracks.retain(|x| x.id != t)),
    ];
    for (what, edit) in edits {
        let mut s = Session::default();
        s.pool.insert(SourceId(906), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] })));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let clip = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "x", SourceId(906), 0, 0, 48_000));
        for (param, value) in [("eq.output_gain", -20.0), ("comp.threshold", -40.0)] {
            s.edit.values.insert(format!("clip_fx.{}.{param}", clip.0), value);
        }
        let mut other = s.clone();
        edit(&mut other, t);
        let [plain, edited] = [false, true].map(|with_edit| {
            let mut eng = MixEngine::new(48_000.0, 512);
            eng.set_external_instances(true);
            let mut maker = PartsMaker::default();
            let mut out = vec![vec![0.0; 512]; 2];
            for block in 0..20 {
                let there_and_back = [&other, &s];
                let sent = if with_edit && block == 19 { &there_and_back[..] } else { &there_and_back[1..] };
                for s in sent {
                    if let Some((parts, now)) = maker.parts(s, 48_000.0, 512, &[], &[]) {
                        assert!(eng.offer(parts).is_none());
                        maker = now;
                    }
                }
                eng.render(&s, block * 512, 512, &mut out);
                eng.take_offered(&mut offers());
            }
            assert_eq!(eng.parts_made_here(), 0, "{what}");
            out
        });
        assert!(plain[0].iter().any(|x| *x != 0.0));
        assert_eq!(edited, plain, "{what}");
    }
}

/// An engine that was offered more than it keeps gives the parts back and goes on with its own.
#[test]
fn an_engine_with_too_many_offers_makes_its_own_parts() {
    let mut s = Session::default();
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let mut maker = PartsMaker::default();
    let mut refused = 0;
    for _ in 0..MAX_OFFERS + 3 {
        s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let (parts, now) = maker.parts(&s, 48_000.0, 512, &[], &[]).unwrap();
        refused += usize::from(eng.offer(parts).is_some());
        maker = now;
    }
    assert!(refused > 0);
    eng.render(&s, 0, 512, &mut [vec![0.0; 512], vec![0.0; 512]]);
    assert_eq!(eng.strips.len(), s.tracks.len());
    assert!(eng.parts_made_here() > 0);
}

/// Every edit is followed by a re-sync on the audio thread: a fader move keeps the processing
/// order the engine has, and a new routing gets a new one.
#[test]
fn a_fader_move_keeps_the_processing_order_and_a_new_routing_does_not() {
    let mut s = Session::default();
    let busses = [s.add_bus("a", ChannelFormat::Stereo), s.add_bus("b", ChannelFormat::Stereo)];
    let auxes = busses.map(|b| {
        let t = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().mixer.input = Route::Bus(b);
        t
    });
    s.track_mut(auxes[0]).unwrap().mixer.output = Route::Bus(busses[1]);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.ensure_synced(&s);
    assert_eq!(eng.order, [0, 1]);
    let place = eng.order.as_ptr();
    s.track_mut(auxes[0]).unwrap().mixer.volume_db = -6.0;
    eng.adopt(Vec::new());
    eng.ensure_synced(&s);
    assert_eq!(eng.order.as_ptr(), place, "a fader move keeps the order");
    // The other way round: the second aux feeds the first.
    s.track_mut(auxes[0]).unwrap().mixer.output = Route::Main;
    s.track_mut(auxes[1]).unwrap().mixer.output = Route::Bus(busses[0]);
    eng.adopt(Vec::new());
    eng.ensure_synced(&s);
    assert_eq!(eng.order, [1, 0]);
}

#[test]
fn stopped_monitoring_does_not_click() {
    let mut s = Session::default();
    s.edit.click = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.metronome = true;
    eng.monitor_only = true;
    let mut out = vec![vec![0.0f32; 512]; 2];
    for _ in 0..4 {
        eng.render(&s, 0, 512, &mut out);
        assert!(out.iter().all(|c| c.iter().all(|x| *x == 0.0)));
    }
}

/// Renders `len` frames from zero the way playback does (metronome on), in blocks of `block`.
fn render_playback(s: &Session, len: usize, block: usize, recording: bool) -> Vec<Vec<f32>> {
    let mut eng = MixEngine::new(s.sample_rate.as_f64() as f32, block);
    eng.metronome = true;
    eng.recording = recording;
    let mut out = vec![vec![0.0f32; len]; 2];
    let mut tmp = vec![vec![0.0f32; block]; 2];
    let mut done = 0usize;
    while done < len {
        let n = (len - done).min(block);
        eng.render(s, done as i64, n, &mut tmp);
        for (o, t) in out.iter_mut().zip(tmp.iter()) {
            if let (Some(d), Some(src)) = (o.get_mut(done..done + n), t.get(..n)) {
                d.copy_from_slice(src);
            }
        }
        done += n;
    }
    out
}

#[test]
fn click_sounds_on_every_beat_only_in_playback() {
    let mut s = Session::default();
    let beat = s.sample_rate.as_f64() as usize * 60 / 120; // 120 BPM quarter notes
    let len = beat * 8;
    s.edit.click = true;
    // Offline renders (bounces, stems) never print the metronome.
    let offline = render_range(&s, Range::new(0, len as i64), 512);
    assert!(offline.iter().all(|c| c.iter().all(|x| *x == 0.0)));

    let out = render_playback(&s, len, 512, false);
    for b in 0..8usize {
        let at = b * beat;
        let on: f32 = out[0][at..at + 200].iter().map(|x| x.abs()).fold(0.0, f32::max);
        let off: f32 = out[0][at + beat / 2..at + beat / 2 + 200].iter().map(|x| x.abs()).fold(0.0, f32::max);
        assert!(on > 0.1, "beat {b} should click, peak {on}");
        assert_eq!(off, 0.0, "between beats must stay silent");
        assert_eq!(out[0][at], out[1][at], "both channels get the click");
    }
    // Blocks that start mid-beat render the same clicks as a single pass.
    let split = render_playback(&s, len, 97, false);
    assert_eq!(out, split);
}

#[test]
fn dotted_quarter_click_in_six_eight_fires_twice_per_bar_and_preserves_default() {
    let mut s = Session::default();
    s.tempo.set_meter(0, 6, 8).unwrap();
    s.edit.click = true;
    s.edit.values.insert("click.note_value".into(), 4.0);
    s.edit.set_flag("click.dotted", true);
    let out = render_playback(&s, 48_000 * 3, 512, false);
    for at in [0, 36_000, 72_000, 108_000] {
        assert!(out[0][at..at + 200].iter().any(|v| v.abs() > 0.1), "expected dotted-quarter click at {at}");
    }
    for at in [18_000, 54_000, 90_000] {
        assert!(out[0][at..at + 200].iter().all(|v| *v == 0.0), "unexpected click at {at}");
    }
    let mut legacy = Session::default();
    legacy.tempo.set_meter(0, 6, 8).unwrap();
    legacy.edit.click = true;
    let default = render_playback(&legacy, 48_000, 512, false);
    for at in [0, 12_000, 24_000, 36_000] {
        assert!(default[0][at..at + 200].iter().any(|v| v.abs() > 0.1), "legacy denominator click missing at {at}");
    }
}

#[test]
fn eighth_note_click_accents_only_the_bar_downbeat_and_is_block_continuous() {
    let mut s = Session::default();
    s.tempo.set_meter(0, 4, 4).unwrap();
    s.edit.click = true;
    s.edit.values.insert("click.note_value".into(), 8.0);
    let whole = render_playback(&s, 48_000, 512, false);
    let split = render_playback(&s, 48_000, 97, false);
    assert_eq!(whole, split, "changing callback block size preserves click timing and envelopes");
    let peak = |start: usize| whole[0][start..start + 200].iter().map(|v| v.abs()).fold(0.0f32, f32::max);
    let downbeat = peak(0);
    let second_subdivision = peak(12_000);
    let next_beat = peak(24_000);
    assert!(downbeat > second_subdivision * 1.1, "bar downbeat is accented: {downbeat} vs {second_subdivision}");
    assert!((second_subdivision - next_beat).abs() < 1e-6, "later subdivisions, including the rest of beat 1, are normal clicks");
}

#[test]
fn click_timing_ignores_saturating_bar_numbers_across_meter_changes() {
    let mut session = Session::default();
    session.tempo.set_meter(4 * soundcraft_time::TICKS_PER_QUARTER, 6, 8).unwrap();
    session.edit.click = true;
    for (denominator, next_click) in [(None, 108_000), (Some(4.0), 132_000)] {
        if let Some(denominator) = denominator {
            session.edit.values.insert("click.note_value".into(), denominator);
            session.edit.set_flag("click.dotted", true);
        }
        let ordinary = render_playback(&session, 144_000, 512, false);
        for at in [0, 96_000, next_click] {
            assert!(ordinary[0][at..at + 200].iter().any(|sample| sample.abs() > 0.1), "expected click at {at}");
        }
        let mut renumbered = session.clone();
        renumbered.tempo.set_first_bar(i64::MAX);
        let actual = render_playback(&renumbered, 144_000, 97, false);
        assert_eq!(actual, ordinary, "display labels must not change the click grid or its accents");
    }
}

#[test]
fn click_only_during_record_follows_recording() {
    let mut s = Session::default();
    s.edit.click = true;
    s.edit.set_flag("click.only_during_record", true);
    let idle = render_playback(&s, 48_000, 512, false);
    assert!(idle.iter().all(|c| c.iter().all(|x| *x == 0.0)));
    let rec = render_playback(&s, 48_000, 512, true);
    assert!(rec.iter().any(|c| c.iter().any(|x| x.abs() > 0.1)));
}

/// A session with one track of `fmt` playing a distinct DC level per channel (0.1, 0.2, …).
fn multichannel_session(fmt: ChannelFormat, main: ChannelFormat, frames: usize) -> (Session, TrackId) {
    let mut s = Session::default();
    s.outputs[0].format = main;
    let t = s.add_track(TrackKind::Audio, fmt, None);
    let chans: Vec<Vec<f32>> = (0..fmt.channels()).map(|c| (0..frames).map(|i| 0.1 * (c + 1) as f32 + (i % 7) as f32 * 1e-3).collect()).collect();
    s.pool.insert(SourceId(901), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: chans })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "mc", SourceId(901), 0, 0, frames as i64));
    (s, t)
}

#[test]
fn surround_track_passes_through_bit_exact() {
    let (s, _) = multichannel_session(ChannelFormat::Surround51, ChannelFormat::Surround51, 4800);
    let src = s.pool.get(SourceId(901)).unwrap().buffer.channels.clone();
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert_eq!(out.len(), 6);
    for (o, x) in out.iter().zip(src.iter()) {
        assert_eq!(o, x, "5.1 → 5.1 must be bit-exact");
    }
}

#[test]
fn surround_to_stereo_folds_down_itu() {
    let (s, _) = multichannel_session(ChannelFormat::Surround51, ChannelFormat::Stereo, 4800);
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert_eq!(out.len(), 2);
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let x = |c: usize| 0.1 * (c + 1) as f32 + (1000 % 7) as f32 * 1e-3;
    // L R C LFE Ls Rs.
    let l = x(0) + h * x(2) + h * x(4);
    let r = x(1) + h * x(2) + h * x(5);
    assert!((out[0][1000] - l).abs() < 1e-5, "{} vs {l}", out[0][1000]);
    assert!((out[1][1000] - r).abs() < 1e-5, "{} vs {r}", out[1][1000]);
}

#[test]
fn mono_track_on_surround_main_pans() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.outputs[0].format = ChannelFormat::Surround51;
    // No surround pan: stereo behaviour on L/R.
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert_eq!(out.len(), 6);
    let h = 0.5 * gains(0.0, PanLaw::Minus3).0;
    assert!((out[0][100] - h).abs() < 1e-6 && (out[1][100] - h).abs() < 1e-6);
    assert!(out[2..].iter().all(|c| c[100].abs() < 1e-7));
    // Front centre: the centre speaker only.
    s.track_mut(t).unwrap().mixer.surround = Some(SurroundPan::default());
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert!((out[2][100] - 0.5).abs() < 1e-4, "{}", out[2][100]);
    assert!(out.iter().enumerate().all(|(c, x)| c == 2 || x[100].abs() < 1e-4));
    // Rear right with LFE: Rs plus the LFE send.
    s.track_mut(t).unwrap().mixer.surround = Some(SurroundPan { x: 1.0, y: -1.0, lfe_db: -6.0, ..SurroundPan::default() });
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut buf = vec![vec![0.0; 512]; 6];
    eng.render(&s, 0, 512, &mut buf);
    assert!((buf[5][100] - 0.5).abs() < 1e-4 && (buf[3][100] - 0.5 * db_to_gain(-6.0)).abs() < 1e-4);
    assert_eq!(eng.main_meter.peaks.len(), 6);
    assert_eq!(eng.meters.get(&t).map(|m| m.peaks.len()), Some(1));
    // A stereo device buffer gets the first two channels.
    let mut two = vec![vec![1.0; 512]; 2];
    eng.render(&s, 512, 512, &mut two);
    assert!(two[0][10].abs() < 1e-6);
}

#[test]
fn surround_busses_and_master_fader() {
    let (mut s, t) = multichannel_session(ChannelFormat::Surround51, ChannelFormat::Surround51, 4800);
    let bus = s.add_bus("Stem", ChannelFormat::Surround51);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Surround51, Some("Stem"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(t).unwrap().mixer.output = Route::Bus(bus);
    let m = s.add_track(TrackKind::Master, ChannelFormat::Surround51, None);
    s.track_mut(m).unwrap().mixer.volume_db = -6.0;
    let out = render_range(&s, Range::new(0, 4800), 512);
    let g = db_to_gain(-6.0);
    for (c, ch) in out.iter().enumerate() {
        let x = 0.1 * (c + 1) as f32 + (1000 % 7) as f32 * 1e-3;
        assert!((ch[1000] - x * g).abs() < 1e-5, "channel {c}: {} vs {}", ch[1000], x * g);
    }
    // A mono track reaches a mono bus at unity; only the aux's panner applies.
    let (mut s, t) = session_with_dc(0.5, 4800);
    let bus = s.add_bus("Mono", ChannelFormat::Mono);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("M"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(aux).unwrap().mixer.pan = vec![-1.0];
    s.track_mut(t).unwrap().mixer.output = Route::Bus(bus);
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert!((out[0][1000] - 0.5 * gains(-1.0, PanLaw::Minus3).0).abs() < 1e-6, "{}", out[0][1000]);
}

/// #1718: a mono track into a mono bus, by output or by send, has no panner,
/// so the pan law applies once, at the aux that feeds the stereo main.
#[test]
fn mono_into_mono_bus_passes_at_unity() {
    for by_send in [false, true] {
        for pan in [0.0, -1.0, 0.7] {
            let (mut s, t) = session_with_dc(0.5, 4800);
            let bus = s.add_bus("Mono", ChannelFormat::Mono);
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("M"));
            s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
            let tr = s.track_mut(t).unwrap();
            tr.mixer.pan = vec![pan];
            if by_send {
                tr.mixer.output = Route::None;
                let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
                send.level_db = 0.0;
                send.pan = pan;
                send.follow_main_pan = false;
                tr.mixer.sends[0] = Some(send);
            } else {
                tr.mixer.output = Route::Bus(bus);
            }
            let out = render_range(&s, Range::new(0, 4800), 512);
            let want = 0.5 * gains(0.0, PanLaw::Minus3).0;
            for ch in &out[..2] {
                assert!((ch[1000] - want).abs() < 1e-6, "send {by_send}, pan {pan}: {} vs {want}", ch[1000]);
            }
        }
    }
}

#[test]
fn surround_upmix_and_downmix_between_layouts() {
    // 5.1 → 7.1: shared speakers map 1:1; 5.x surrounds pan between the 7.1 sides and rears.
    let (s, _) = multichannel_session(ChannelFormat::Surround51, ChannelFormat::Surround71, 2000);
    let out = render_range(&s, Range::new(0, 2000), 512);
    assert_eq!(out.len(), 8);
    let x = |c: usize| 0.1 * (c + 1) as f32 + (100 % 7) as f32 * 1e-3;
    for (c, ch) in out.iter().enumerate().take(4) {
        assert!((ch[100] - x(c)).abs() < 1e-6);
    }
    let e_ls = out[4][100].powi(2) + out[6][100].powi(2);
    assert!((e_ls - x(4).powi(2)).abs() < 1e-5, "Ls energy is preserved");
}

/// A send mixed straight onto a bus can follow another contribution in the same buffer.
#[test]
fn a_wide_send_adds_to_every_channel_only_inside_its_span() {
    let format = ChannelFormat::Ambisonics(7);
    let input: Vec<_> = (1..=64).map(|c| vec![c as f32 / 64.0; 3]).collect();
    let mut bus = vec![vec![0.25; 3]; 64];
    assert!(add_matching_send(&input, format, &mut bus, format, 1..2, 0.5));
    for (c, channel) in bus.iter().enumerate() {
        assert_eq!(channel.as_slice(), [0.25, 0.25 + (c + 1) as f32 / 128.0, 0.25], "channel {}", c + 1);
    }
}

#[test]
fn every_channel_of_a_higher_order_ambisonics_track_reaches_its_bus() {
    for order in 1..=7 {
        let format = ChannelFormat::Ambisonics(order);
        let (mut s, t) = multichannel_session(format, ChannelFormat::Stereo, 2000);
        let (direct, sent) = (s.add_bus("Direct", format), s.add_bus("Sent", format));
        let mixer = &mut s.track_mut(t).unwrap().mixer;
        mixer.output = Route::Bus(direct);
        let mut send = soundcraft_model::SendSlot::new(Route::Bus(sent));
        send.level_db = 0.0;
        mixer.sends[0] = Some(send);
        for bus in [direct, sent] {
            let out = render_bus(&s, bus, Range::new(0, 2000), 512);
            assert_eq!(out.len(), format.channels());
            for (c, ch) in out.iter().enumerate() {
                let want = 0.1 * (c + 1) as f32 + (100 % 7) as f32 * 1e-3;
                assert!((ch[100] - want).abs() < 1e-5, "order {order}, channel {}: {} is not {want}", c + 1, ch[100]);
            }
        }
    }
}

/// Through a bus into an aux, out of a named output path, and into another order: the channels both ends have go
/// straight through, and no others appear.
#[test]
fn higher_order_ambisonics_keeps_its_channels_through_an_aux_an_output_path_and_another_order() {
    let level = |c: usize| 0.1 * (c + 1) as f32 + (100 % 7) as f32 * 1e-3;
    for (from, to) in [(4, 4), (7, 7), (4, 7), (7, 4)] {
        let (from, to) = (ChannelFormat::Ambisonics(from), ChannelFormat::Ambisonics(to));
        let (mut s, t) = multichannel_session(from, ChannelFormat::Stereo, 2000);
        s.outputs.push(soundcraft_model::OutputPath { name: "Dome".into(), first_channel: 2, format: to });
        let (sent, back) = (s.add_bus("Sent", from), s.add_bus("Back", to));
        s.track_mut(t).unwrap().mixer.output = Route::Bus(sent);
        for output in [Route::Bus(back), Route::Hardware("Dome".into())] {
            let aux = s.add_track(TrackKind::Aux, from, None);
            let mixer = &mut s.track_mut(aux).unwrap().mixer;
            mixer.input = Route::Bus(sent);
            mixer.output = output;
        }
        let bus = render_bus(&s, back, Range::new(0, 2000), 512);
        let mut mix = MixEngine::new(48_000.0, 512);
        mix.set_hardware_channels(2 + to.channels());
        mix.render(&s, 0, 512, &mut vec![vec![0.0f32; 512]; 2]);
        let path = mix.hardware_output().get(2..).unwrap();
        for (what, out) in [("bus", &bus[..]), ("output path", path)] {
            assert_eq!(out.len(), to.channels());
            for (c, ch) in out.iter().enumerate() {
                let want = if c < from.channels() { level(c) } else { 0.0 };
                assert!((ch[100] - want).abs() < 1e-5, "{from:?} to {to:?}, {what}, channel {}: {} is not {want}", c + 1, ch[100]);
            }
        }
    }
}

#[test]
fn apply_matrix_span_matches_the_plain_per_sample_sum() {
    let src: Vec<Vec<f32>> = (0..3).map(|c| (0..300).map(|i| ((i * 7 + c * 13) % 23) as f32 * 0.037 - 0.4).collect()).collect();
    let short = vec![src[0].clone(), src[1][..150].to_vec(), src[2].clone()];
    let mut layouts: Vec<Vec<(usize, usize, f32)>> =
        vec![vec![(0, 0, 0.7)], vec![(0, 0, 0.7), (1, 1, -0.3)], vec![(0, 0, 0.6), (1, 0, 0.45), (1, 1, 1.0)]];
    layouts.push(vec![(0, 0, 0.5), (1, 0, 0.25), (2, 0, 0.125), (2, 1, 0.9)]);
    for taps in &layouts {
        let mut m = pan::Matrix::SILENT;
        for &(s, d, g) in taps {
            m[s][d] = g;
        }
        for input in [&src, &short] {
            for span in [0..300, 17..211, 140..160, 250..400, 5..5] {
                let mut got: Vec<Vec<f32>> = (0..2).map(|d| (0..300).map(|i| (i + d) as f32 * 1e-3).collect()).collect();
                let mut want = got.clone();
                pan::apply_matrix_span(input, span.clone(), &mut got, &m, 0.8);
                for (d, out) in want.iter_mut().enumerate() {
                    for (i, o) in out.iter_mut().enumerate().take(span.end).skip(span.start) {
                        let mut acc = 0.0f32;
                        for (s, row) in m.iter().enumerate().take(input.len()) {
                            if row[d] != 0.0 {
                                acc += input[s].get(i).copied().unwrap_or(0.0) * 0.8 * row[d];
                            }
                        }
                        if m.iter().take(input.len()).any(|row| row[d] != 0.0) {
                            *o += acc;
                        }
                    }
                }
                let bits = |v: &Vec<Vec<f32>>| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
                assert_eq!(bits(&got), bits(&want), "taps {taps:?}, span {span:?}");
            }
        }
    }
}

/// A volume lane through `points` (sample, dB).
fn volume_lane(points: &[(i64, f32)]) -> soundcraft_model::AutomationLane {
    let mut l = soundcraft_model::AutomationLane::new(AutoParam::Volume);
    for &(at, db) in points {
        l.set_point(at, db);
    }
    l
}

/// Volume automation is read at every sample: a breakpoint acts on its own sample, and between
/// breakpoints the gain follows the lane (linear in dB), whatever size the render blocks are. A
/// 480-sample crossfade used to be resolved once per block, so it moved by up to a block and left
/// a hole or not depending on where the block edge fell.
#[test]
fn volume_automation_follows_its_breakpoints_in_any_block_size() {
    let (mut s, a) = session_with_dc(0.5, 8192);
    let b = add_dc_track(&mut s, 0.5, 8192);
    // A falls from 0 to -144 dB across 2760..3240 while B rises, and back across 5760..6240.
    let fall = volume_lane(&[(0, 0.0), (2760, 0.0), (3240, -144.0), (5760, -144.0), (6240, 0.0)]);
    let rise = volume_lane(&[(0, -144.0), (2760, -144.0), (3240, 0.0), (5760, 0.0), (6240, -144.0)]);
    // One track's level at 0 dB, through the pan law.
    let per_track = render_range(&s, Range::new(0, 64), 64)[0][0] / 2.0;
    s.track_mut(a).unwrap().automation.push(fall.clone());
    s.track_mut(b).unwrap().automation.push(rise.clone());
    let want = |i: i64| per_track * (db_to_gain(fall.value_at(i, 0.0)) + db_to_gain(rise.value_at(i, 0.0)));
    for block in [1024, 512, 333, 64] {
        let out = render_range(&s, Range::new(0, 8192), block);
        for (i, &x) in out[0].iter().enumerate() {
            let w = want(i as i64);
            assert!((x - w).abs() <= 1e-5 * w.max(1e-3), "block {block}, sample {i}: {x} vs {w}");
        }
    }
}

/// Delays its input by `n` samples from its first block, like a lookahead limiter, but reports
/// that latency only after its first block and an `idle`, the way a CLAP plugin applies a new
/// latency through a restart (LSP Limiter: 0 at `activate`, a restart request once it processed).
struct LateLatency {
    inner: Box<dyn Plugin>,
    n: usize,
    lines: Vec<std::collections::VecDeque<f32>>,
    processed: bool,
    reported: usize,
    /// What it reports at each `idle` once it has processed (the last one stays).
    steps: std::collections::VecDeque<usize>,
    /// How many times it was prepared.
    prepares: Arc<std::sync::atomic::AtomicUsize>,
}

impl LateLatency {
    /// Prepared, as the host hands it over.
    fn new(n: usize) -> Self {
        Self::stepping(n, &[n])
    }

    /// Delays by `n` from the start, but reports `steps` one `idle` at a time.
    fn stepping(n: usize, steps: &[usize]) -> Self {
        let mut p = LateLatency {
            inner: soundcraft_dsp::create("gain").unwrap(),
            n,
            lines: Vec::new(),
            processed: false,
            reported: 0,
            steps: steps.iter().copied().collect(),
            prepares: Arc::default(),
        };
        p.prepare(48_000.0, 512, 2);
        p
    }
}

impl Plugin for LateLatency {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
        self.lines = vec![std::iter::repeat_n(0.0, self.n).collect(); ch];
        self.prepares.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    fn reset(&mut self) {
        self.lines.iter_mut().for_each(|l| l.iter_mut().for_each(|x| *x = 0.0));
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for (c, line) in io.iter_mut().zip(&mut self.lines) {
            for x in c.iter_mut().take(frames) {
                line.push_back(*x);
                *x = line.pop_front().unwrap();
            }
        }
        self.processed = true;
    }
    fn latency(&self) -> usize {
        self.reported
    }
    fn idle(&mut self) {
        if self.processed
            && let Some(r) = self.steps.pop_front()
        {
            self.reported = r;
        }
    }
}

/// A hosted insert that reports its latency only after the first block (on a track, or on the
/// master, whose latency is read before it processes) still lines up from the first sample.
#[test]
fn offline_renders_follow_a_latency_reported_after_the_first_block() {
    for kind in [TrackKind::Audio, TrackKind::Master] {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        let n = 4096;
        let mut clicks = vec![0.0f32; n];
        for at in [100, 3000] {
            clicks[at] = 0.25;
        }
        s.pool.insert(SourceId(902), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![clicks.clone(), clicks] })));
        let mut tracks = Vec::new();
        for _ in 0..2 {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            let cid = s.new_clip_id();
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "clicks", SourceId(902), 0, 0, n as i64));
            tracks.push(t);
        }
        let target = if kind == TrackKind::Audio { tracks[0] } else { s.add_track(TrackKind::Master, ChannelFormat::Stereo, None) };
        s.track_mut(target).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.late"));
        let render = |s: &Session| {
            let mut r = RangeRender::new(s, None, Range::new(0, n as i64), 512);
            r.engine().set_external_instances(true);
            r.engine().adopt(vec![PreparedInstance {
                track: target,
                slot: 0,
                id: "clap:test.late".into(),
                ch: 2,
                plugin: Box::new(LateLatency::new(240)),
                values: None,
            }]);
            let mut out = vec![Vec::new(); 2];
            while let Some((chunk, k)) = r.next_block(s) {
                for (o, c) in out.iter_mut().zip(chunk) {
                    o.extend_from_slice(&c[..k]);
                }
            }
            out
        };
        // Both tracks play the clicks: they land where they are on the timeline.
        let out = render(&s);
        assert_eq!(out[0].len(), n);
        assert_eq!(impulse_at(&out[0]), vec![100, 3000], "{kind:?}: the plugin's 240 samples are compensated from the start");
        // The second track flipped: with the two lined up, nothing is left.
        s.track_mut(tracks[1]).unwrap().mixer.phase_invert = true;
        let out = render(&s);
        assert!(out.iter().flatten().all(|x| x.abs() < 1e-6), "{kind:?}: the tracks line up");
    }
}

/// The Compressor's lookahead goes up from nothing halfway, by its automation: from there on every track is held back
/// by 240 samples, and the last click of the other one is still in the render, which goes on that much longer.
#[test]
fn a_render_goes_on_for_a_delay_that_goes_up_on_the_way() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let n = 8192;
    let mut clicks = vec![0.0f32; n];
    for at in [100, 8000] {
        clicks[at] = 0.25;
    }
    s.pool.insert(SourceId(902), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![clicks.clone(), clicks] })));
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let cid = s.new_clip_id();
    s.track_mut(other).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "clicks", SourceId(902), 0, 0, n as i64));
    let slow = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let track = s.track_mut(slow).unwrap();
    track.mixer.inserts[0] = Some(Insert::new("compressor"));
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: 0, param: "lookahead".into() });
    lane.set_point(4095, 0.0);
    lane.set_point(4096, 5.0);
    track.automation.push(lane);
    for block in [512, 1000] {
        let out = render_range(&s, Range::new(0, n as i64), block);
        assert_eq!((out[0].len(), impulse_at(&out[0])), (n + 240, vec![100, 8240]), "blocks of {block}");
    }
    // Down again before the end of the range, also in its last block: the click after the range stays out.
    for down in [5000, 7000] {
        let lane = &mut s.track_mut(slow).unwrap().automation[0];
        lane.points.truncate(2);
        lane.set_point(down - 1, 5.0);
        lane.set_point(down, 0.0);
        for block in [512, 1000] {
            let out = render_range(&s, Range::new(0, 7_900), block);
            assert_eq!((out[0].len(), impulse_at(&out[0])), (7_900, vec![100]), "down at {down}, blocks of {block}");
        }
    }
    // Down where the range ends, or one block later: what went out by then stays, and nothing follows.
    for (down, len) in [(7900, 7900), (8000, 8000)] {
        let lane = &mut s.track_mut(slow).unwrap().automation[0];
        lane.points.truncate(2);
        lane.set_point(down - 1, 5.0);
        lane.set_point(down, 0.0);
        let out = render_range(&s, Range::new(0, 7_900), 100);
        assert_eq!((out[0].len(), impulse_at(&out[0])), (len, vec![100]), "down at {down}");
    }
}

/// A fader that opens only after the range ends doesn't make its track heard in the range, even when another
/// track's latency makes the render run on past the range's end.
#[test]
fn a_fader_that_opens_in_the_latency_flush_is_not_heard() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let n = 4096;
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; n]; 2] })));
    let mut tracks = Vec::new();
    for _ in 0..2 {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "tone", SourceId(903), 0, 0, n as i64));
        tracks.push(t);
    }
    let (late, shut) = (tracks[0], tracks[1]);
    s.track_mut(late).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.late"));
    let point = |at: i64, value: f32| soundcraft_model::AutomationPoint { at, value };
    s.track_mut(shut).unwrap().lane_mut(&AutoParam::Volume).points = vec![point(0, -144.0), point(n as i64 - 1, -144.0), point(n as i64, 0.0)];
    let mut r = RangeRender::new(&s, None, Range::new(0, n as i64), 512);
    r.engine().set_external_instances(true);
    r.engine().adopt(vec![PreparedInstance {
        track: late,
        slot: 0,
        id: "clap:test.late".into(),
        ch: 2,
        plugin: Box::new(LateLatency::new(240)),
        values: None,
    }]);
    while r.next_block(&s).is_some() {}
    assert!(r.rendered().end > n as i64, "the render runs on past the range");
    let heard = r.tracks_heard(&s);
    assert!(heard.contains(&late) && !heard.contains(&shut), "{heard:?}");
}

/// A track that gets into a bounce of the main mix only by a send, or by the main path's name, is heard in it, so its
/// missing file is named. One that goes to another output path is neither.
#[test]
fn a_track_is_heard_in_a_bounce_when_a_send_takes_it_there() {
    let path = |name: &str, first_channel| soundcraft_model::OutputPath { name: name.into(), format: ChannelFormat::Stereo, first_channel };
    let named = |name: &str| Route::Hardware(name.into());
    let routes = [
        (Route::None, Route::Main),
        (Route::None, named("speakers")),
        (named("Speakers"), Route::None),
        (Route::None, named("Cue")),
        (named("Cue"), Route::None),
    ];
    for (output, sent) in routes {
        let mut s = Session { outputs: vec![path("Speakers", 0), path("Cue", 2)], ..Session::default() };
        s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4096]; 2] })));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let clip = s.new_clip_id();
        let track = s.track_mut(t).unwrap();
        track.playlist_mut().unwrap().clips.push(Clip::audio(clip, "tone", SourceId(903), 0, 0, 4096));
        track.mixer.output = output.clone();
        track.mixer.sends[0] = Some(soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(sent.clone()) });
        let mut r = RangeRender::new(&s, None, Range::new(0, 4096), 512);
        let mut sounds = false;
        while let Some((chunk, n)) = r.next_block(&s) {
            sounds |= chunk.iter().any(|c| c[..n].iter().any(|x| *x != 0.0));
        }
        assert_eq!(r.tracks_heard(&s).contains(&t), sounds, "output {output:?}, send {sent:?}");
        assert_eq!(sounds, output != named("Cue") && sent != named("Cue"), "output {output:?}, send {sent:?}");
    }
}

/// A delay whose length changes while it plays, as `latency` says: like a look-ahead being turned.
struct MovingDelay {
    inner: Box<dyn Plugin>,
    latency: Arc<std::sync::atomic::AtomicUsize>,
    past: Vec<Vec<f32>>,
}

impl Plugin for MovingDelay {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, _: f32, _: usize, ch: usize) {
        self.past = vec![Vec::new(); ch];
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let latency = self.latency();
        for (c, past) in io.iter_mut().zip(&mut self.past) {
            for x in c.iter_mut().take(frames) {
                past.push(*x);
                *x = past.len().checked_sub(1 + latency).map_or(0.0, |i| past[i]);
            }
        }
    }
    fn latency(&self) -> usize {
        self.latency.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// A plugin's latency goes up from nothing, down and up again while it plays, on a track or on an
/// aux: the flipped copy without the plugin cancels it in every block, the ones of the changes
/// too, and no delay line or buffer for one is made anew on the audio thread. Neither is it when
/// delay compensation and the pre-fader switch are only turned on during playback.
#[test]
fn a_latency_that_changes_while_playing_stays_lined_up() {
    for (on_aux, pre_fader) in [(false, false), (true, false), (true, true)] {
        let mut s = Session::default();
        s.edit.delay_compensation = false;
        let n = 48_000;
        let noise: Vec<f32> = (0..n).map(|i| ((i * 7919) % 1000) as f32 / 4000.0 + 0.01).collect();
        s.pool.insert(SourceId(904), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![noise.clone(), noise] })));
        let tracks: Vec<TrackId> = (0..2)
            .map(|_| {
                let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
                let cid = s.new_clip_id();
                s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "noise", SourceId(904), 0, 0, n as i64));
                t
            })
            .collect();
        s.track_mut(tracks[1]).unwrap().mixer.phase_invert = true;
        let target = if on_aux {
            let bus = s.add_bus("fx", ChannelFormat::Stereo);
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
            s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
            let feed = &mut s.track_mut(tracks[0]).unwrap().mixer;
            if pre_fader {
                let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
                send.pre_fader = false;
                send.level_db = 0.0;
                feed.sends[0] = Some(send);
                feed.output = Route::None;
            } else {
                feed.output = Route::Bus(bus);
            }
            aux
        } else {
            tracks[0]
        };
        s.track_mut(target).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.moving"));
        let latency = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut plugin = MovingDelay { inner: soundcraft_dsp::create("gain").unwrap(), latency: Arc::clone(&latency), past: Vec::new() };
        plugin.prepare(48_000.0, 512, 2);
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        eng.adopt(vec![PreparedInstance { track: target, slot: 0, id: "clap:test.moving".into(), ch: 2, plugin: Box::new(plugin), values: None }]);
        let rings = |eng: &MixEngine| -> Vec<*const f32> {
            tracks
                .iter()
                .chain([&target])
                .flat_map(|t| {
                    let st = &eng.strips[t];
                    let lines = [&st.align, &st.align_pre, &st.out_extra].map(|d| &d.bufs);
                    lines.into_iter().chain([&st.outbuf, &st.pre]).flatten().map(|b| b.as_ptr()).collect::<Vec<_>>()
                })
                .collect()
        };
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut before = Vec::new();
        for b in 0..80usize {
            match b {
                10 => {
                    s.edit.delay_compensation = true;
                    if let Some(send) = &mut s.track_mut(tracks[0]).unwrap().mixer.sends[0] {
                        send.pre_fader = true;
                    }
                }
                20 => latency.store(240, std::sync::atomic::Ordering::Relaxed),
                35 => latency.store(4000, std::sync::atomic::Ordering::Relaxed),
                50 => latency.store(16, std::sync::atomic::Ordering::Relaxed),
                65 => latency.store(300, std::sync::atomic::Ordering::Relaxed),
                _ => {}
            }
            eng.render(&s, (b * 512) as i64, 512, &mut out);
            let left = out.iter().flatten().fold(0.0f32, |p, x| p.max(x.abs()));
            assert!(left < 1e-5, "aux {on_aux}, pre-fader {pre_fader}, block {b}: {left} is left of the two copies");
            if b == 0 {
                before = rings(&eng);
            }
        }
        assert!(eng.track_latency + eng.aux_latency > 0, "the latency was followed");
        assert_eq!(rings(&eng), before, "aux {on_aux}, pre-fader {pre_fader}: a delay line or its buffer was made anew");
    }
}

/// The first aux of a session, or a pre-fader send added to every track, makes no delay buffer on
/// the tracks that were there: a big session would make hundreds in one playing block.
#[test]
fn the_first_aux_makes_no_delay_buffers_on_the_other_tracks() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let tracks: Vec<TrackId> = (0..3).map(|_| s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None)).collect();
    let bus = s.add_bus("fx", ChannelFormat::Stereo);
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0f32; 512]; 2];
    let buffers = |eng: &MixEngine| -> Vec<(*const f32, usize)> {
        let of = |t: &TrackId| {
            let st = &eng.strips[t];
            [&st.align.bufs, &st.align_pre.bufs, &st.out_extra.bufs, &st.outbuf, &st.pre]
                .into_iter()
                .flatten()
                .map(|b| (b.as_ptr(), b.capacity()))
                .collect()
        };
        tracks.iter().flat_map(|t| -> Vec<_> { of(t) }).collect()
    };
    eng.render(&s, 0, 512, &mut out);
    let before = buffers(&eng);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    for &t in &tracks {
        let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
        send.pre_fader = true;
        s.track_mut(t).unwrap().mixer.sends[0] = Some(send);
    }
    eng.render(&s, 512, 512, &mut out);
    assert_eq!(buffers(&eng), before);
}

/// A track that was left out for a while (inactive, without an output, its pre-fader send off)
/// comes back just as a delay comes up: nothing it played before is heard again.
#[test]
fn a_delay_that_comes_up_does_not_replay_audio_from_before_a_break() {
    for way in ["inactive", "no output", "send off"] {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        let mut tone = vec![0.25f32; 1536];
        tone.resize(8192, 0.0);
        s.pool.insert(SourceId(905), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone.clone(), tone] })));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let other = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let bus = s.add_bus("fx", ChannelFormat::Stereo);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "tone", SourceId(905), 0, 0, 8192));
        if way == "send off" {
            let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
            send.level_db = 0.0;
            let m = &mut s.track_mut(t).unwrap().mixer;
            m.sends[0] = Some(send);
            m.output = Route::None;
        }
        // The output's own line waits for the auxes, the others for the slowest track.
        let slow = if way == "no output" { aux } else { other };
        s.track_mut(slow).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.moving"));
        let latency = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut plugin = MovingDelay { inner: soundcraft_dsp::create("gain").unwrap(), latency: Arc::clone(&latency), past: Vec::new() };
        plugin.prepare(48_000.0, 512, 2);
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        eng.adopt(vec![PreparedInstance { track: slow, slot: 0, id: "clap:test.moving".into(), ch: 2, plugin: Box::new(plugin), values: None }]);
        let take_part = |s: &mut Session, on: bool| {
            let track = s.track_mut(t).unwrap();
            match way {
                "inactive" => track.inactive = !on,
                "no output" => track.mixer.output = if on { Route::Main } else { Route::None },
                _ => track.mixer.sends[0].as_mut().unwrap().pre_fader = on,
            }
        };
        let mut out = vec![vec![0.0f32; 512]; 2];
        for b in 0..8usize {
            take_part(&mut s, !(3..6).contains(&b));
            if b == 6 {
                latency.store(240, std::sync::atomic::Ordering::Relaxed);
            }
            eng.render(&s, (b * 512) as i64, 512, &mut out);
            let peak = out.iter().flatten().fold(0.0f32, |p, x| p.max(x.abs()));
            assert_eq!(peak > 0.0, b < 3, "{way}, block {b}: {peak}");
        }
        assert!(eng.track_latency + eng.aux_latency > 0, "{way}: the delay came up");
    }
}

/// An echo 1000 samples later whose memory survives `reset` and is cleared only by `prepare`,
/// like a VST3 processor: its reset only flushes notes, and activating it again clears its audio.
struct KeepsTail {
    inner: Box<dyn Plugin>,
    ring: Vec<Vec<f32>>,
    pos: usize,
}

impl KeepsTail {
    /// Prepared, as the host hands it over.
    fn new() -> Self {
        let mut p = KeepsTail { inner: soundcraft_dsp::create("gain").unwrap(), ring: Vec::new(), pos: 0 };
        p.prepare(48_000.0, 512, 2);
        p
    }
}

impl Plugin for KeepsTail {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
        self.ring = vec![vec![0.0; 1000]; ch];
        self.pos = 0;
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for i in 0..frames {
            for (c, ring) in io.iter_mut().zip(&mut self.ring) {
                let old = std::mem::replace(&mut ring[self.pos], c[i]);
                c[i] += 0.5 * old;
            }
            self.pos = (self.pos + 1) % 1000;
        }
    }
}

/// Starting the first block over must not keep what the discarded pass left in an insert whose
/// own reset keeps its audio (a VST3 tail), on any track.
#[test]
fn a_first_block_rendered_again_carries_nothing_from_the_discarded_pass() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let n = 4096;
    let mut clicks = vec![0.0f32; n];
    for at in [100, 3000] {
        clicks[at] = 0.25;
    }
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![clicks.clone(), clicks] })));
    let mut tracks = Vec::new();
    for slot in ["clap:test.late", "clap:test.tail"] {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "clicks", SourceId(903), 0, 0, n as i64));
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(slot));
        tracks.push(t);
    }
    let mut r = RangeRender::new(&s, None, Range::new(0, n as i64), 512);
    r.engine().set_external_instances(true);
    r.engine().adopt(vec![
        PreparedInstance { track: tracks[0], slot: 0, id: "clap:test.late".into(), ch: 2, plugin: Box::new(LateLatency::new(240)), values: None },
        PreparedInstance { track: tracks[1], slot: 0, id: "clap:test.tail".into(), ch: 2, plugin: Box::new(KeepsTail::new()), values: None },
    ]);
    let mut out = vec![Vec::new(); 2];
    while let Some((chunk, k)) = r.next_block(&s) {
        for (o, c) in out.iter_mut().zip(chunk) {
            o.extend_from_slice(&c[..k]);
        }
    }
    assert_eq!(impulse_at(&out[0]), vec![100, 1100, 3000, 4000], "the clicks and their echoes, and no echo of the first pass");
}

/// Clicks at 100 and 3000 on a stereo track with `plugin` as its insert, rendered in 512-sample
/// blocks: where the clicks land.
fn clicks_through(plugin: LateLatency) -> Vec<usize> {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let n = 4096;
    let mut clicks = vec![0.0f32; n];
    for at in [100, 3000] {
        clicks[at] = 0.25;
    }
    s.pool.insert(SourceId(904), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![clicks.clone(), clicks] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "clicks", SourceId(904), 0, 0, n as i64));
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.late"));
    let mut r = RangeRender::new(&s, None, Range::new(0, n as i64), 512);
    r.engine().set_external_instances(true);
    r.engine().adopt(vec![PreparedInstance { track: t, slot: 0, id: "clap:test.late".into(), ch: 2, plugin: Box::new(plugin), values: None }]);
    let mut out = Vec::new();
    while let Some((chunk, k)) = r.next_block(&s) {
        out.extend_from_slice(&chunk[0][..k]);
    }
    impulse_at(&out)
}

/// How long the plugins of an Aux and a Master take is noted before they run, so that the rest of the mix waits for them
/// in the same block. An automated delay has one value in both places.
#[test]
fn the_mix_waits_as_long_as_the_plugins_of_an_aux_and_a_master_take() {
    for on_master in [false, true] {
        let (mut s, t) = session_with_dc(0.5, 9_600);
        let bus = s.add_bus("Verb", ChannelFormat::Stereo);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let on = if on_master { master } else { aux };
        let late = || {
            let mut insert = Insert::new("compressor");
            insert.params.insert("lookahead".into(), 5.0);
            Some(insert)
        };
        let source = &mut s.track_mut(t).unwrap().mixer;
        source.sends[0] = Some(soundcraft_model::SendSlot::new(Route::Bus(bus)));
        source.inserts[0] = late();
        let target = s.track_mut(on).unwrap();
        target.mixer.inserts[..2].fill(late());
        let lane = target.lane_mut(&AutoParam::Plugin { slot: 1, param: "lookahead".into() });
        lane.set_point(999, 0.0);
        lane.set_point(1_000, 5.0);
        let mut mixer = MixEngine::new(48_000.0, 64);
        let mut out = vec![vec![0.0; 64]; 2];
        let mut waits = Vec::new();
        for block in 0..50 {
            mixer.render(&s, block * 64, 64, &mut out);
            let takes = |id| mixer.strips[&id].plugins.iter().flatten().map(|p| p.plugin.latency()).sum::<usize>();
            assert_eq!(mixer.latency, takes(t) + takes(on), "on the Master: {on_master}, block {block}");
            waits.push(mixer.latency);
        }
        waits.dedup();
        assert_eq!(waits, [480, 720], "on the Master: {on_master}");
    }
}

/// A plugin whose latency settles in two steps (it changes again on the first block rendered a
/// second time) still lines up: the render starts over until no latency changes.
#[test]
fn a_latency_that_settles_in_two_steps_still_lines_up() {
    assert_eq!(clicks_through(LateLatency::stepping(240, &[120, 240])), vec![100, 3000]);
    assert_eq!(clicks_through(LateLatency::new(240)), vec![100, 3000], "one step");
}

/// An instrument's latency is compensated like an insert's (#1476), so either one reported late
/// renders the first block again (every hosted instance is prepared a second time).
#[test]
fn an_insert_or_instrument_latency_reported_late_renders_the_first_block_again() {
    for insert_too in [false, true] {
        let (mut s, a) = session_with_dc(0.5, 4096);
        let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(inst).unwrap().instrument = Some(Insert::new("clap:test.inst"));
        let synth = LateLatency::new(64);
        let prepares = Arc::clone(&synth.prepares);
        let mut adopt =
            vec![PreparedInstance { track: inst, slot: INSTRUMENT_SLOT, id: "clap:test.inst".into(), ch: 2, plugin: Box::new(synth), values: None }];
        if insert_too {
            s.track_mut(a).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.late"));
            adopt.push(PreparedInstance {
                track: a,
                slot: 0,
                id: "clap:test.late".into(),
                ch: 1,
                plugin: Box::new(LateLatency::new(240)),
                values: None,
            });
        }
        let mut r = RangeRender::new(&s, None, Range::new(0, 4096), 512);
        r.engine().set_external_instances(true);
        r.engine().adopt(adopt);
        while r.next_block(&s).is_some() {}
        assert_eq!(prepares.load(std::sync::atomic::Ordering::Relaxed), 2, "with an insert reporting late too: {insert_too}");
    }
}

/// An instrument that loads in the background from its first block on, stays silent until it has
/// processed `need` frames after that, then plays 1.0 while a note is held. Like [`LateLatency`], it
/// can report a latency late, so that the render prepares it again.
struct SlowStart {
    inner: LateLatency,
    need: usize,
    ran: usize,
    /// When it first processed. It is loaded [`SlowStart::SETTLES`] later: frames processed before that
    /// don't count, and a note that starts before that is cut off.
    first: Option<std::time::Instant>,
    note: bool,
}

impl SlowStart {
    const SETTLES: std::time::Duration = std::time::Duration::from_millis(100);

    fn loaded(&self) -> bool {
        self.first.is_some_and(|t| t.elapsed() >= Self::SETTLES)
    }
}

impl Plugin for SlowStart {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
        self.ran = 0;
        self.first = None;
    }
    fn reset(&mut self) {
        self.inner.reset();
        self.note = false;
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn note_on(&mut self, _: usize, _: u8, _: u8) {
        self.note = self.loaded();
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.first.get_or_insert_with(std::time::Instant::now);
        let level = if self.note && self.ran >= self.need { 1.0 } else { 0.0 };
        if self.loaded() {
            self.ran += frames;
        }
        io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = level));
        self.inner.process(io, frames);
    }
    fn latency(&self) -> usize {
        self.inner.latency()
    }
    fn idle(&mut self) {
        self.inner.idle();
    }
}

/// #2958: some instruments play at full level only after they processed a little audio, which only
/// counts once they have loaded, a moment of real time after they started to. A note at the start of a
/// render still sounds from its start, also when the first block is rendered again.
#[test]
fn a_note_at_the_start_of_a_render_waits_for_no_instrument() {
    for latency in [0, 64] {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(inst).unwrap().instrument = Some(Insert::new("clap:test.slow"));
        let cid = s.new_clip_id();
        let mut notes = soundcraft_midi::Sequence::default();
        notes.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 9600 });
        s.track_mut(inst).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "note", 0, 96_000, notes));
        let plugin = SlowStart { inner: LateLatency::new(latency), need: 6144, ran: 0, first: None, note: false };
        let mut r = RangeRender::new(&s, None, Range::new(0, 9600), 512);
        r.engine().set_external_instances(true);
        r.engine().adopt(vec![PreparedInstance {
            track: inst,
            slot: INSTRUMENT_SLOT,
            id: "clap:test.slow".into(),
            ch: 2,
            plugin: Box::new(plugin),
            values: None,
        }]);
        let mut out = Vec::new();
        while let Some((chunk, k)) = r.next_block(&s) {
            out.extend_from_slice(&chunk[0][..k]);
        }
        assert_eq!(out.len(), 9600, "latency {latency}");
        assert_eq!(out.iter().position(|x| x.abs() > 0.1), Some(0), "latency {latency}: where the note starts");
    }
}

/// A [`SlowStart`] that asks to be restarted when it processes, `asks` times, like a CLAP plugin: the
/// next `idle` prepares it again, which makes it cold, with the same latency.
struct Restarts {
    inner: SlowStart,
    asks: usize,
    /// It only asks once it has loaded.
    once_loaded: bool,
    asked: bool,
    done: usize,
}

impl Plugin for Restarts {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn note_on(&mut self, at: usize, note: u8, velocity: u8) {
        self.inner.note_on(at, note, velocity);
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.asked |= self.done < self.asks && (!self.once_loaded || self.inner.loaded());
        self.inner.process(io, frames);
    }
    fn latency(&self) -> usize {
        self.inner.latency()
    }
    fn idle(&mut self) {
        if std::mem::take(&mut self.asked) {
            self.done += 1;
            self.inner.note = false;
            self.inner.prepare(48_000.0, 512, 2);
        }
        self.inner.idle();
    }
    fn restarts(&self) -> usize {
        self.done
    }
}

/// An instrument that asks to be restarted once it processes, and maybe again after that, is
/// restarted and warm again before the first block, so a note there sounds from its start.
#[test]
fn a_restart_an_instrument_asks_for_does_not_cut_off_the_first_note() {
    for (asks, once_loaded) in [(1, false), (2, false), (1, true)] {
        let mut s = Session::default();
        let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(inst).unwrap().instrument = Some(Insert::new("clap:test.restarts"));
        let cid = s.new_clip_id();
        let mut notes = soundcraft_midi::Sequence::default();
        notes.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 9600 });
        s.track_mut(inst).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "note", 0, 96_000, notes));
        let inner = SlowStart { inner: LateLatency::new(0), need: 6144, ran: 0, first: None, note: false };
        let plugin = Restarts { inner, asks, once_loaded, asked: false, done: 0 };
        let mut r = RangeRender::new(&s, None, Range::new(0, 9600), 512);
        r.engine().set_external_instances(true);
        r.engine().adopt(vec![PreparedInstance {
            track: inst,
            slot: INSTRUMENT_SLOT,
            id: "clap:test.restarts".into(),
            ch: 2,
            plugin: Box::new(plugin),
            values: None,
        }]);
        let mut out = Vec::new();
        while let Some((chunk, k)) = r.next_block(&s) {
            out.extend_from_slice(&chunk[0][..k]);
        }
        assert_eq!(out.len(), 9600);
        assert_eq!(out.iter().position(|x| x.abs() < 0.1), None, "where the note stops, asked {asks} times, once loaded: {once_loaded}");
    }
}

/// Plays 1.0 while a note is held. It reports a latency of 64 samples as soon as it processes, or
/// already in the `idle` before that, but only delays by it once prepared again.
struct LatencyFromRestart {
    inner: Box<dyn Plugin>,
    reported: usize,
    in_idle: bool,
    line: std::collections::VecDeque<f32>,
    /// Frame in the next block where the note starts.
    on: Option<usize>,
    held: bool,
}

impl Plugin for LatencyFromRestart {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        self.line = std::iter::repeat_n(0.0, self.reported).collect();
    }
    fn reset(&mut self) {
        self.line.iter_mut().for_each(|x| *x = 0.0);
        (self.on, self.held) = (None, false);
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn note_on(&mut self, at: usize, _: u8, _: u8) {
        self.on = Some(at);
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.reported = 64;
        for i in 0..frames {
            self.held |= self.on == Some(i);
            self.line.push_back(if self.held { 1.0 } else { 0.0 });
            let x = self.line.pop_front().unwrap();
            io.iter_mut().for_each(|c| c[i] = x);
        }
        self.on = None;
    }
    fn latency(&self) -> usize {
        self.reported
    }
    fn idle(&mut self) {
        if self.in_idle {
            self.reported = 64;
        }
    }
}

/// A latency reported while the instrument warms up starts the render over, like one reported on
/// the first block: a note keeps its place.
#[test]
fn a_latency_reported_during_the_warm_up_keeps_a_note_in_its_place() {
    for in_idle in [false, true] {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(inst).unwrap().instrument = Some(Insert::new("clap:test.latency"));
        let cid = s.new_clip_id();
        let mut notes = soundcraft_midi::Sequence::default();
        notes.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 9600 });
        s.track_mut(inst).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "note", 1000, 96_000, notes));
        let plugin = LatencyFromRestart {
            inner: soundcraft_dsp::create("gain").unwrap(),
            reported: 0,
            in_idle,
            line: Default::default(),
            on: None,
            held: false,
        };
        let mut r = RangeRender::new(&s, None, Range::new(0, 4096), 512);
        r.engine().set_external_instances(true);
        r.engine().adopt(vec![PreparedInstance {
            track: inst,
            slot: INSTRUMENT_SLOT,
            id: "clap:test.latency".into(),
            ch: 2,
            plugin: Box::new(plugin),
            values: None,
        }]);
        let mut out = Vec::new();
        while let Some((chunk, k)) = r.next_block(&s) {
            out.extend_from_slice(&chunk[0][..k]);
        }
        assert_eq!(out.iter().position(|x| x.abs() > 0.1), Some(1000), "where the note starts, reported before the warm-up: {in_idle}");
    }
}

/// What a [`Reloads`] shows the test from outside.
#[derive(Default)]
struct Reloading {
    /// How many times it was prepared.
    prepares: std::sync::atomic::AtomicUsize,
    loading: std::sync::atomic::AtomicBool,
    /// Whether it got to process or to idle at all.
    ran: std::sync::atomic::AtomicBool,
    dropped: std::sync::atomic::AtomicBool,
}

/// Plays 1.0 while a note is held. A note makes it report another latency at the next `idle`, `changes`
/// times at most, which it delays by once prepared again. That also makes it load its sounds
/// anew, for `loads` of real time: it swallows notes until then, and reads a file at once and
/// each `idle` for the first `reads` of it.
struct Reloads {
    inner: Box<dyn Plugin>,
    seen: Arc<Reloading>,
    changes: usize,
    loads: std::time::Duration,
    reads: std::time::Duration,
    prepared: Option<std::time::Instant>,
    reported: usize,
    /// A note came, so there is another latency to report.
    found: bool,
    line: std::collections::VecDeque<f32>,
    /// Frames in the next block where a note starts and ends.
    on: Option<usize>,
    off: Option<usize>,
    held: bool,
}

impl Reloads {
    /// Longer than a render waits for an instrument that reads no file, where it can tell.
    const LOADS: std::time::Duration = std::time::Duration::from_millis(if cfg!(any(windows, target_os = "macos")) { 400 } else { 100 });

    fn new(changes: usize, loads: std::time::Duration) -> Self {
        Reloads {
            inner: soundcraft_dsp::create("gain").unwrap(),
            seen: Arc::default(),
            changes,
            loads,
            reads: loads,
            prepared: None,
            reported: 0,
            found: false,
            line: Default::default(),
            on: None,
            off: None,
            held: false,
        }
    }

    fn loading(&self) -> bool {
        self.prepared.is_some_and(|t| t.elapsed() < self.loads)
    }

    fn read_a_file() {
        use std::io::Read as _;
        let file = std::env::current_exe().and_then(std::fs::File::open);
        file.and_then(|mut f| f.read(&mut [0u8; 4096])).expect("a file to read");
    }
}

impl Drop for Reloads {
    fn drop(&mut self) {
        self.seen.dropped.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Plugin for Reloads {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        self.line = std::iter::repeat_n(0.0, self.reported).collect();
        self.prepared = Some(std::time::Instant::now());
        if !self.loads.is_zero() {
            Self::read_a_file();
        }
        self.seen.prepares.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.seen.loading.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    fn reset(&mut self) {
        self.line.iter_mut().for_each(|x| *x = 0.0);
        (self.on, self.off, self.held) = (None, None, false);
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn note_on(&mut self, at: usize, _: u8, _: u8) {
        self.found = true;
        self.on = (!self.loading()).then_some(at);
    }
    fn note_off(&mut self, at: usize, _: u8) {
        self.off = Some(at);
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.seen.ran.store(true, std::sync::atomic::Ordering::Relaxed);
        for i in 0..frames {
            self.held = (self.held && self.off != Some(i)) || self.on == Some(i);
            self.line.push_back(if self.held { 1.0 } else { 0.0 });
            let x = self.line.pop_front().unwrap();
            io.iter_mut().for_each(|c| c[i] = x);
        }
        (self.on, self.off) = (None, None);
    }
    fn latency(&self) -> usize {
        self.reported
    }
    fn idle(&mut self) {
        self.seen.ran.store(true, std::sync::atomic::Ordering::Relaxed);
        let loading = self.loading();
        if self.prepared.is_some_and(|t| t.elapsed() < self.reads) {
            Self::read_a_file();
        }
        self.seen.loading.store(loading, std::sync::atomic::Ordering::Relaxed);
        if std::mem::take(&mut self.found) && self.changes > 0 {
            self.changes -= 1;
            self.reported += 64;
        }
    }
}

/// A session with a note at 100 on an instrument track, held to the end of its clip at 96100.
fn session_that_reloads() -> (Session, TrackId) {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(inst).unwrap().instrument = Some(Insert::new("clap:test.reloads"));
    let cid = s.new_clip_id();
    let mut notes = soundcraft_midi::Sequence::default();
    notes.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 3840 });
    s.track_mut(inst).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "note", 100, 96_000, notes));
    (s, inst)
}

/// A render of it on `plugin`, and what the plugin shows of itself.
fn render_of(plugin: Reloads) -> (Session, RangeRender, Arc<Reloading>) {
    let (s, inst) = session_that_reloads();
    let seen = plugin.seen.clone();
    let mut r = RangeRender::new(&s, None, Range::new(0, 4096), 512);
    r.engine().set_external_instances(true);
    r.engine().adopt(vec![PreparedInstance {
        track: inst,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.reloads".into(),
        ch: 2,
        plugin: Box::new(plugin),
        values: None,
    }]);
    (s, r, seen)
}

/// An instrument that finds a latency on the first block, and loads its sounds again when it is prepared
/// for it, is waited for a moment at a time, as at the start of a render: the window can draw and drop
/// the render in between. One that goes on has the note in its place.
#[test]
fn a_render_that_starts_over_returns_while_the_instrument_loads_again() {
    use std::sync::atomic::Ordering::Relaxed;
    for cancel in [true, false] {
        let (s, mut r, seen) = render_of(Reloads::new(1, Reloads::LOADS));
        let mut out = Vec::new();
        let mut returned = 0;
        while let Some((chunk, k)) = r.next_block(&s) {
            out.extend_from_slice(&chunk[0][..k]);
            if seen.prepares.load(Relaxed) > 0 && seen.loading.load(Relaxed) {
                assert_eq!(k, 0, "samples delivered while the instrument loads");
                returned += 1;
                if cancel {
                    break;
                }
            }
        }
        assert!(returned > 0, "the render kept the thread while the instrument loaded again");
        if cancel {
            drop(r);
            assert!(seen.dropped.load(Relaxed), "the instrument goes with the render");
            assert!(out.is_empty());
            continue;
        }
        assert_eq!(out.len(), 4096);
        assert_eq!(out.iter().position(|x| x.abs() > 0.1), Some(100), "where the note starts");
        assert_eq!(out[100..].iter().position(|x| x.abs() < 0.1), None, "where it stops");
    }
}

/// An instrument that never stops loading, and reports another latency each time the render starts over,
/// doesn't get the longest wait each time: that is for all of them together.
#[test]
fn a_latency_that_never_settles_does_not_wait_the_longest_time_again_and_again() {
    let limit = std::time::Duration::from_secs(2);
    let (s, mut r, seen) = render_of(Reloads::new(usize::MAX, std::time::Duration::MAX));
    r.set_wait_limit(limit);
    let started = std::time::Instant::now();
    let mut n = 0;
    while let Some((_, k)) = r.next_block(&s) {
        n += k;
    }
    // The latency goes up once more behind the first block, and the render goes on for that.
    assert_eq!((n, r.grown()), (4096 + 64, 64));
    let again = seen.prepares.load(std::sync::atomic::Ordering::Relaxed);
    assert!(again > 1, "it started over {again} times");
    assert!(started.elapsed() < limit * 2, "it waited {:?} with a limit of {limit:?}, over {again} new starts", started.elapsed());
}

/// One that stops reading files for a while before it has loaded, as on a busy machine, is waited for
/// all the same, also when it read them only while it was made.
#[test]
fn a_render_waits_for_an_instrument_that_pauses_while_it_loads() {
    // It pauses for longer than a render waits for one that reads no file.
    let loads = Reloads::LOADS + Reloads::LOADS / 2;
    let (s, _) = session_that_reloads();
    for reads in [loads / 6, std::time::Duration::ZERO] {
        let make = move || {
            let mut plugin = Reloads::new(0, loads);
            plugin.reads = reads;
            plugin
        };
        let out = with_reloads(make, |_| render_range(&s, Range::new(0, 4096), 512));
        assert_eq!(out[0].iter().position(|x| x.abs() > 0.1), Some(100), "where the note starts, with reads for {reads:?}");
    }
}

/// Runs `f` where the instrument of [`session_that_reloads`] is what `make` gives, and tells what the
/// last one made shows of itself.
fn with_reloads<T>(make: impl Fn() -> Reloads + 'static, f: impl FnOnce(&dyn Fn() -> Arc<Reloading>) -> T) -> T {
    let last: std::rc::Rc<std::cell::RefCell<Arc<Reloading>>> = Default::default();
    let made = last.clone();
    instances::register_test_plugin("clap:test.reloads", move || {
        let plugin = make();
        *made.borrow_mut() = plugin.seen.clone();
        Box::new(plugin)
    });
    let out = f(&|| last.borrow().clone());
    instances::unregister_test_plugin("clap:test.reloads");
    out
}

/// The timing the stems of a mix are rendered with is that of the mix once its instruments found their
/// latencies, also when they still load where it is measured.
#[test]
fn the_timing_of_a_mix_waits_for_an_instrument_that_loads() {
    let (mut s, inst) = session_that_reloads();
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(inst).unwrap().mixer.sends[0] = Some(soundcraft_model::SendSlot::new(Route::Bus(bus)));
    let of = |plugin: fn() -> Reloads| with_reloads(plugin, |_| Alignment::of(&s, Range::new(0, 4096)));
    let known = of(|| {
        let mut plugin = Reloads::new(0, std::time::Duration::ZERO);
        plugin.reported = 64;
        plugin
    });
    assert!(known.path.is_some() && known.tracks >= 64, "{known:?}");
    assert_eq!(of(|| Reloads::new(1, Reloads::LOADS)), known);
}

/// A freeze gives its caller the thread back while the instrument loads, so its window can draw and drop
/// it, and has all of what the track plays when it goes on.
#[test]
fn a_freeze_waits_for_an_instrument_that_loads() {
    use std::sync::atomic::Ordering::Relaxed;
    let (s, inst) = session_that_reloads();
    for cancel in [true, false] {
        with_reloads(
            || Reloads::new(1, Reloads::LOADS),
            |seen| {
                let mut freeze = crate::FreezeRender::new(&s, inst).unwrap();
                let mut waited = 0;
                let out = loop {
                    let done = freeze.step(|| false).unwrap();
                    if done.is_some() {
                        break done;
                    }
                    if seen().loading.load(Relaxed) {
                        assert_eq!(freeze.progress(), 0.0, "nothing is rendered while it loads");
                        waited += 1;
                        // The second time is the one after its latency changed.
                        if cancel && seen().prepares.load(Relaxed) > 1 {
                            break None;
                        }
                    }
                };
                assert!(waited > 0, "the freeze kept the thread while the instrument loaded");
                drop(freeze);
                assert!(seen().dropped.load(Relaxed), "the instrument goes with the freeze");
                assert_eq!(out.is_none(), cancel);
                let Some(out) = out else { return };
                assert_eq!(out[0].iter().position(|x| x.abs() > 0.1), Some(100), "where the note starts");
                assert_eq!(out[0].iter().skip(100).position(|x| x.abs() < 0.1), None, "where it stops");
                assert_eq!(out[0].len(), 96_100, "it goes on to the end of its clip");
            },
        );
    }
}

/// A frozen track plays its render: its instrument isn't run, given time to load, or waited for.
#[test]
fn a_render_does_not_wait_for_the_instrument_of_a_frozen_track() {
    let (mut s, inst) = session_that_reloads();
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 8192]; 2] };
    s.pool.insert(SourceId(905), Arc::new(SourceAudio::new(audio)));
    freeze::set_frozen_source(&mut s, inst, Some(SourceId(905)));
    with_reloads(
        || Reloads::new(1, Reloads::LOADS),
        |seen| {
            let mut r = RangeRender::new(&s, None, Range::new(0, 4096), 512);
            let mut n = 0;
            while let Some((chunk, k)) = r.next_block(&s) {
                assert!(k > 0, "the render waited after {n} samples");
                assert!(chunk[0][..k].iter().all(|x| x.abs() > 0.1), "the render of the track plays");
                n += k;
            }
            assert_eq!(n, 4096);
            assert!(!seen().ran.load(std::sync::atomic::Ordering::Relaxed), "its instrument ran");
        },
    );
}

/// A master fader's breakpoint acts on its own sample too.
#[test]
fn master_volume_automation_follows_its_breakpoints_in_any_block_size() {
    let (mut s, _) = session_with_dc(0.5, 4096);
    let dry = render_range(&s, Range::new(0, 64), 64)[0][0];
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    let lane = volume_lane(&[(0, 0.0), (1500, 0.0), (1501, -144.0), (2600, -144.0), (2700, -6.0)]);
    s.track_mut(m).unwrap().automation.push(lane.clone());
    for block in [1024, 256, 100] {
        let out = render_range(&s, Range::new(0, 4096), block);
        for (i, &x) in out[0].iter().enumerate() {
            let w = dry * db_to_gain(lane.value_at(i as i64, 0.0));
            assert!((x - w).abs() <= 1e-5 * w.max(1e-3), "block {block}, sample {i}: {x} vs {w}");
        }
    }
}

/// `scale` gives what `db_to_gain` gives sample by sample, from a ramp's first sample to its last:
/// silence at or below -144 dB, the cap, NaN, extreme values and one- or two-sample ramps.
#[test]
fn stepped_fader_ramps_match_converting_every_sample() {
    let cases: &[(&str, f32, f32, usize, f32)] = &[
        ("down to silence", 0.0, -144.0, 480, 12.0),
        ("up from silence", -144.0, 0.0, 480, 12.0),
        ("across the cap", 6.0, 18.0, 300, 12.0),
        ("below the floor and back", -200.0, -20.0, 512, 12.0),
        ("flat", -6.0, -6.0, 1024, 12.0),
        ("one sample", -6.0, 3.0, 1, 12.0),
        ("two samples", -6.0, 3.0, 2, 12.0),
        ("empty", 0.0, -6.0, 0, 12.0),
        ("NaN start", f32::NAN, -3.0, 64, 12.0),
        ("long ramp in one block", 0.0, -60.0, 16_384, 12.0),
        ("recover from deep silence", -10_000.0, 0.0, 1024, 12.0),
        ("descend from extreme trim", 10_000.0, -100.0, 1024, 12.0),
        ("no cap", -12.0, 6.0, 1000, f32::INFINITY),
        ("gain helper ceiling", 300.0, 0.0, 1024, f32::INFINITY),
        ("extreme exact endpoint", -1e20, -20.0, 64, 12.0),
        ("negative infinite start", f32::NEG_INFINITY, -20.0, 64, 12.0),
        ("positive infinite end", -20.0, f32::INFINITY, 64, 12.0),
        ("opposite infinities", f32::NEG_INFINITY, f32::INFINITY, 64, 12.0),
    ];
    for &(name, d0, d1, n, max_db) in cases {
        let mut x = vec![1.0f32; n];
        crate::automation::scale(&mut x, d0, d1, max_db);
        for (k, &got) in x.iter().enumerate() {
            let at = if k == 0 {
                d0
            } else if k + 1 == n {
                d1
            } else {
                let t = k as f64 / (n - 1) as f64;
                (f64::from(d0) * (1.0 - t) + f64::from(d1) * t) as f32
            };
            let want = if d0.is_nan() || d1.is_nan() || at.is_nan() { 0.0 } else { db_to_gain(at.min(max_db)) };
            assert!((got - want).abs() <= 1e-5 * want.max(1e-6) || (got == 0.0 && want == 0.0), "{name}, sample {k} of {n}: {got} vs {want}");
        }
        if d0.is_nan() || d1.is_nan() {
            assert!(x.iter().all(|&g| g == 0.0), "{name}: a NaN end is silence");
            continue;
        }
        assert_eq!(x.first().copied().unwrap_or(0.0), if n == 0 { 0.0 } else { db_to_gain(d0.min(max_db)) }, "{name}: first sample exact");
        if n > 1 {
            assert_eq!(x[n - 1], db_to_gain(d1.min(max_db)), "{name}: last sample exact");
        }
    }
}

/// Volume, trim and VCA lanes with breakpoints at different samples add up at every sample, a
/// muted track stays silent, and a render that starts inside a ramp or has breakpoints on block
/// edges reads the same curve.
#[test]
fn summed_fader_lanes_are_read_at_every_sample() {
    let (mut s, a) = session_with_dc(0.5, 12_288);
    let muted = add_dc_track(&mut s, 0.5, 12_288);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, None);
    let one_track = render_range(&s, Range::new(0, 64), 64)[0][0] / 2.0;
    s.track_mut(muted).unwrap().mixer.mute = true;
    let vol = volume_lane(&[(0, 0.0), (1024, 0.0), (2048, -30.0), (4096, -6.0)]);
    let mut trim = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: u8::MAX, param: "trim".into() });
    for (at, db) in [(0, 0.0), (1500, 0.0), (3000, 6.0)] {
        trim.set_point(at, db);
    }
    let vca_lane = volume_lane(&[(0, 0.0), (5120, 0.0), (7000, -12.0)]);
    let tr = s.track_mut(a).unwrap();
    tr.automation.push(vol.clone());
    tr.automation.push(trim.clone());
    tr.mixer.vca = Some(vca.0);
    s.track_mut(vca).unwrap().automation.push(vca_lane.clone());
    // dB at `i`, from the breakpoints themselves.
    let lin = |pts: &[(i64, f32)], i: i64| match pts.iter().position(|p| p.0 > i) {
        None => pts[pts.len() - 1].1,
        Some(0) => pts[0].1,
        Some(k) => pts[k - 1].1 + (pts[k].1 - pts[k - 1].1) * ((i - pts[k - 1].0) as f32 / (pts[k].0 - pts[k - 1].0) as f32),
    };
    let want = |i: i64| {
        let db = lin(&[(0, 0.0), (1024, 0.0), (2048, -30.0), (4096, -6.0)], i)
            + lin(&[(0, 0.0), (1500, 0.0), (3000, 6.0)], i)
            + lin(&[(0, 0.0), (5120, 0.0), (7000, -12.0)], i);
        one_track * db_to_gain(db.min(12.0))
    };
    for (start, block) in [(0i64, 1024), (0, 512), (1700, 333), (1024, 1024), (2047, 64)] {
        let out = render_range(&s, Range::new(start, 12_288), block);
        for (k, &x) in out[0].iter().enumerate() {
            let i = start + k as i64;
            let w = want(i);
            assert!((x - w).abs() <= 1e-5 * w.max(1e-3), "start {start}, block {block}, sample {i}: {x} vs {w}");
        }
    }
}

/// Consolidate's clip-effect pass, processing every clip's effects across the whole selection
/// (what `render_clips` did before it limited them to the clip and its tail).
fn render_clips_full_span(s: &Session, track: TrackId, range: Range) -> Vec<Vec<f32>> {
    let t = s.track(track).unwrap();
    let len = range.len() as usize;
    let mut out = vec![vec![0.0f32; len]; t.channels().max(1)];
    for c in t.clips().iter().filter(|c| !c.muted && c.range().overlaps(&range)) {
        let params = crate::clips::clip_fx_params(s, c.id.0).unwrap();
        let mut fx = crate::clips::ClipFx::new(48_000.0, out.len());
        fx.configure(params);
        fx.reset();
        for done in (0..len).step_by(4096) {
            let n = (len - done).min(4096);
            let mut block = vec![vec![0.0f32; n]; out.len()];
            fx.render(s, c, range.start + done as i64, n, &mut block);
            for (o, b) in out.iter_mut().zip(&block) {
                o[done..done + n].iter_mut().zip(b).for_each(|(x, y)| *x += y);
            }
        }
    }
    out
}

/// A clip stores only the settings that were changed. The others are still what they were when songs were first made with
/// them, whatever a new Compressor insert starts with.
#[test]
fn a_clips_compressor_keeps_the_settings_the_song_does_not_store() {
    let render = |stored: &[(&str, f64)]| {
        let (mut s, t) = session_with_dc(0.5, 24_000);
        let clip = s.track(t).unwrap().clips()[0].id;
        for (k, v) in stored {
            s.edit.values.insert(format!("clip_fx.{}.{k}", clip.0), *v);
        }
        render_range(&s, Range::new(0, 24_000), 512)
    };
    let all = [("comp.attack", 40.0), ("comp.threshold", -20.0), ("comp.ratio", 4.0), ("comp.release", 100.0), ("comp.knee", 6.0)];
    assert!(render(&all[..1]) == render(&all), "a setting the clip lacks is not what it was");
    assert!(render(&all[..1]) != render(&[]), "the compressor is heard");
}

#[test]
fn consolidate_clip_effects_cover_the_clip_and_its_tail() {
    let fx_sets: [&[(&str, f64)]; 3] =
        [&[("comp.lookahead", 5.0), ("comp.threshold", -20.0), ("gain", -6.0)], &[("eq.hpf_on", 1.0), ("gain", 3.0)], &[("eq.low_shelf_gain", 12.0)]];
    for (k, params) in fx_sets.iter().enumerate() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4800]] })));
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "dc", SourceId(900), 0, 20_000, 4800));
        for (param, value) in params.iter() {
            s.edit.values.insert(format!("clip_fx.{}.{param}", cid.0), *value);
        }
        let range = Range::new(5_000, 100_000);
        let got = render_clips(&s, t, range);
        let want = render_clips_full_span(&s, t, range);
        assert_eq!(got.len(), want.len());
        assert!(want[0].iter().any(|x| x.abs() > 0.05), "the fixture should sound");
        if k == 0 {
            // The compressor's lookahead moves nothing: the clip sounds from its first sample to its last.
            let sounds: Vec<usize> = (0..got[0].len()).filter(|&i| got[0][i].abs() > 1e-3).collect();
            assert_eq!(sounds, (15_000..19_800).collect::<Vec<_>>());
        }
        for (i, (a, b)) in got[0].iter().zip(&want[0]).enumerate() {
            assert!((a - b).abs() < 1e-5, "set {k}, sample {i}: {a} vs {b}");
        }
    }
}

/// A clip that starts a few frames into the selection: it sounds as in a render of the full span, whose
/// 32-frame effect chunks the clip's own line up with.
#[test]
fn consolidate_clip_effects_keep_the_reference_chunk_grid() {
    for offset in [1i64, 31, 32, 33, 1000] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4800]] })));
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "dc", SourceId(900), 0, offset, 4800));
        s.edit.values.insert(format!("clip_fx.{}.eq.low_shelf_gain", cid.0), 12.0);
        let range = Range::new(0, 20_000);
        let got = render_clips(&s, t, range);
        let want = render_clips_full_span(&s, t, range);
        for (i, (a, b)) in got[0].iter().zip(&want[0]).enumerate() {
            assert!((a - b).abs() < 1e-5, "clip at {offset}, sample {i}: {a} vs {b}");
        }
    }
}

/// Fades, gain points, stretched and overlapping clips, and effects with a lookahead and a tail: none
/// of them may start again, or drop anything, where one block ends and the next begins.
#[test]
fn clips_rendered_in_blocks_are_the_same_to_the_bit() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let tone = |k: f32| (0..20_000).map(|i| (i as f32 * k).sin() * 0.7).collect::<Vec<f32>>();
    s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone(0.03), tone(0.071)] })));
    let fx: [&[(&str, f64)]; 5] =
        [&[], &[("comp.lookahead", 5.0), ("comp.threshold", -20.0)], &[("eq.low_shelf_gain", 12.0)], &[], &[("gain", -3.0)]];
    for (k, params) in fx.into_iter().enumerate() {
        let id = s.new_clip_id();
        let mut c = Clip::audio(id, "c", SourceId(900), 11 * k as i64, 37 + 2_900 * k as i64, 9_001);
        c.gain_db = -1.7;
        c.fade_in.len = 777;
        c.fade_out.len = 1_003;
        c.gain_env = vec![(100, 0.0), (4_321, -9.0), (8_000, 2.0)];
        c.stretch = if k == 3 { 1.37 } else { 1.0 };
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
        for (param, value) in params {
            s.edit.values.insert(format!("clip_fx.{}.{param}", id.0), *value);
        }
    }
    let range = Range::new(5, 40_000);
    let whole = render_clips(&s, t, range);
    for most in [7, 1_000, 4_096, 9_999] {
        let mut render = ClipsRender::new(&s, t, range);
        let mut got = vec![Vec::new(); 2];
        while let Some((block, n)) = render.next_block(most) {
            assert!(n <= most);
            got.iter_mut().zip(block).for_each(|(g, b)| g.extend_from_slice(&b[..n]));
        }
        assert!(got == whole, "in blocks of {most}");
    }
}

/// The compressor of a clip reads ahead by its lookahead: the clip plays where it lies, whole, and a
/// cut leaves no hole, wherever it falls in the block and wherever playback starts.
#[test]
fn a_clip_with_lookahead_plays_in_place_and_a_cut_leaves_no_hole() {
    const LEN: i64 = 24_000;
    let song = |lookahead: Option<f64>, cut: Option<i64>, loud: bool| {
        let mut s = Session::default();
        s.edit.click = false;
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        // Every sample has a value of its own, so one that is late is told apart.
        let audio = (0..LEN).map(|i| 0.3 + 0.1 * (i as f32 * 0.37).sin()).collect();
        s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![audio] })));
        let end = 700 + LEN;
        let pieces = cut.map_or(vec![(700, end)], |cut| vec![(700, cut), (cut, end)]);
        for (from, to) in pieces {
            let cid = s.new_clip_id();
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "a", SourceId(900), from - 700, from, to - from));
            if let Some(ms) = lookahead {
                s.edit.values.insert(format!("clip_fx.{}.comp.lookahead", cid.0), ms);
                s.edit.values.insert(format!("clip_fx.{}.comp.threshold", cid.0), if loud { 0.0 } else { -20.0 });
            }
        }
        (s, t)
    };
    let play = |s: &Session, start: i64, block: usize| {
        let mut eng = MixEngine::new(48_000.0, block);
        let mut heard = Vec::new();
        while (start + heard.len() as i64) < 700 + LEN + 2_000 {
            let mut out = vec![vec![0.0f32; block]; 2];
            eng.render(s, start + heard.len() as i64, block, &mut out);
            heard.extend_from_slice(&out[0]);
        }
        heard
    };
    let (plain, _) = song(None, None, true);
    for ms in [0.02, 1.0, 5.0, 10.0] {
        for cut in [None, Some(10_000), Some(10_239), Some(10_240), Some(10_241), Some(702)] {
            let (s, t) = song(Some(ms), cut, true);
            for (start, block) in [(0, 512), (0, 64), (333, 1024), (5_000, 512), (10_239, 512), (10_100, 48)] {
                let (got, want) = (play(&s, start, block), play(&plain, start, block));
                let off = got.iter().zip(&want).position(|(a, b)| (a - b).abs() > 1e-5);
                assert_eq!(off, None, "{ms} ms, cut {cut:?}, from {start}, blocks of {block}");
            }
            let range = Range::new(0, 700 + LEN + 2_000);
            let off =
                render_clips(&s, t, range)[0].iter().zip(&render_clips(&plain, plain.tracks[0].id, range)[0]).position(|(a, b)| (a - b).abs() > 1e-5);
            assert_eq!(off, None, "Consolidate, {ms} ms, cut {cut:?}");
            // While it compresses, the level changes but nothing goes silent.
            let (s, _) = song(Some(ms), cut, false);
            let quiet = play(&s, 0, 512).iter().skip(700).take(LEN as usize).filter(|x| x.abs() < 0.01).count();
            assert_eq!(quiet, 0, "{ms} ms, cut {cut:?}: silent samples while it compresses");
        }
    }
}

/// Turning Lookahead up or down while the clip plays neither moves nor repeats its audio.
#[test]
fn changing_the_lookahead_while_a_clip_plays_keeps_it_in_place() {
    let (mut s, t) = session_with_dc(0.5, 48_000);
    s.edit.click = false;
    let ramp = SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![(0..48_000).map(|i| 0.1 + i as f32 / 100_000.0).collect()] });
    s.pool.insert(SourceId(903), Arc::new(ramp));
    if let ClipContent::Audio { source, .. } = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0].content {
        *source = SourceId(903);
    }
    let plain = s.clone();
    let key = format!("clip_fx.{}.comp.lookahead", s.track(t).unwrap().clips()[0].id.0);
    let threshold = key.replace("lookahead", "threshold");
    let (mut eng, mut dry) = (MixEngine::new(48_000.0, 512), MixEngine::new(48_000.0, 512));
    for (b, ms) in [5.0, 5.0, 10.0, 2.0, 0.0, 0.0, 7.0, 7.0, 1.0, 10.0].into_iter().enumerate() {
        s.edit.values.insert(key.clone(), ms);
        s.edit.values.insert(threshold.clone(), 0.0);
        let (mut got, mut want) = (vec![vec![0.0f32; 512]; 2], vec![vec![0.0f32; 512]; 2]);
        eng.render(&s, b as i64 * 512, 512, &mut got);
        dry.render(&plain, b as i64 * 512, 512, &mut want);
        let off = got[0].iter().zip(&want[0]).position(|(a, b)| (a - b).abs() > 1e-5);
        assert_eq!(off, None, "block {b}, {ms} ms");
    }
}

/// Turning Lookahead down doesn't let the EQ carry the audio it has read ahead into what plays before it.
#[test]
fn turning_the_lookahead_down_keeps_later_audio_out_of_the_eq() {
    let (mut s, t) = session_with_dc(0.5, 48_000);
    s.edit.click = false;
    // One click, soon after the first block.
    let click = (0..48_000).map(|i| if i == 980 { 1.0 } else { 0.0 }).collect();
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![click] })));
    if let ClipContent::Audio { source, .. } = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0].content {
        *source = SourceId(903);
    }
    let clip = s.track(t).unwrap().clips()[0].id.0;
    s.edit.values.insert(format!("clip_fx.{clip}.eq.hpf_on"), 1.0);
    s.edit.values.insert(format!("clip_fx.{clip}.comp.threshold"), 0.0);
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut got = vec![vec![0.0f32; 512]; 2];
    for (b, ms) in [10.0, 0.0].into_iter().enumerate() {
        s.edit.values.insert(format!("clip_fx.{clip}.comp.lookahead"), ms);
        eng.render(&s, b as i64 * 512, 512, &mut got);
    }
    let first = got[0].iter().position(|x| x.abs() > 1e-6);
    assert_eq!(first, Some(980 - 512), "nothing before the click");
}

/// The EQ has settled again after Lookahead goes down, also a steep low cut far down.
#[test]
fn turning_the_lookahead_down_leaves_a_low_tone_as_it_is() {
    let run = |before: f64| {
        let (mut s, t) = session_with_dc(0.5, 48_000);
        s.edit.click = false;
        let sine = (0..48_000).map(|i| 0.5 * (i as f64 * 20.0 * std::f64::consts::TAU / 48_000.0).sin() as f32).collect();
        s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![sine] })));
        if let ClipContent::Audio { source, .. } = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0].content {
            *source = SourceId(903);
        }
        let clip = s.track(t).unwrap().clips()[0].id.0;
        for (key, value) in [("eq.hpf_on", 1.0), ("eq.hpf_freq", 20.0), ("eq.hpf_slope", 3.0), ("comp.threshold", 0.0)] {
            s.edit.values.insert(format!("clip_fx.{clip}.{key}"), value);
        }
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut heard = Vec::new();
        for b in 0..80 {
            s.edit.values.insert(format!("clip_fx.{clip}.comp.lookahead"), if b < 60 { before } else { 0.0 });
            let mut out = vec![vec![0.0f32; 512]; 2];
            eng.render(&s, b * 512, 512, &mut out);
            heard.extend_from_slice(&out[0]);
        }
        heard
    };
    let (got, want) = (run(10.0), run(0.0));
    let off = got.iter().zip(&want).skip(60 * 512).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(off < 0.02, "off by {off}");
}

/// A cut made while the clip plays, in audio its effects have read already: both pieces play once.
#[test]
fn a_cut_made_while_a_clip_with_lookahead_plays_leaves_the_sound_alone() {
    for block in [48usize, 512, 1024] {
        for at in [1i64, 100, 300, 479, 481, 700] {
            let (mut s, t) = session_with_dc(0.5, 48_000);
            s.edit.click = false;
            let id = s.track(t).unwrap().clips()[0].id;
            let effects = |s: &mut Session, clip: u64| {
                s.edit.values.insert(format!("clip_fx.{clip}.comp.lookahead"), 10.0);
                s.edit.values.insert(format!("clip_fx.{clip}.comp.threshold"), 0.0);
            };
            effects(&mut s, id.0);
            let whole = s.clone();
            let (mut eng, mut one) = (MixEngine::new(48_000.0, block), MixEngine::new(48_000.0, block));
            let before = 5_000usize.div_ceil(block);
            for b in 0..before + 2_000usize.div_ceil(block) {
                if b == before {
                    let cut = (before * block) as i64 + at;
                    let right = s.new_clip_id();
                    let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
                    let mut piece = clips[0].clone();
                    piece.id = right;
                    piece.length -= cut - piece.start;
                    if let ClipContent::Audio { offset, .. } = &mut piece.content {
                        *offset += cut - piece.start;
                    }
                    piece.start = cut;
                    clips[0].length = cut - clips[0].start;
                    clips.push(piece);
                    effects(&mut s, right.0);
                }
                let (mut got, mut want) = (vec![vec![0.0f32; block]; 2], vec![vec![0.0f32; block]; 2]);
                eng.render(&s, (b * block) as i64, block, &mut got);
                one.render(&whole, (b * block) as i64, block, &mut want);
                let off = got[0].iter().zip(&want[0]).position(|(a, b)| (a - b).abs() > 1e-5);
                assert_eq!(off, None, "blocks of {block}, cut after {at}, block {b}");
            }
        }
    }
}

/// A clip cut where its effects have read it already: its EQ rings out as at any cut, and Undo leaves no hole.
#[test]
fn a_cut_within_the_lookahead_and_its_undo_leave_no_step() {
    let (mut whole, t) = session_with_dc(0.5, 48_000);
    whole.edit.click = false;
    let sine = (0..48_000).map(|i| 0.25 * (i as f32 * 0.008).sin()).collect();
    whole.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![sine] })));
    let id = whole.track(t).unwrap().clips()[0].id;
    let mut cut = whole.clone();
    let right = cut.new_clip_id();
    for s in [&mut whole, &mut cut] {
        for clip in [id.0, right.0] {
            for (key, value) in [("eq.hpf_on", 1.0), ("comp.threshold", 0.0), ("comp.lookahead", 10.0)] {
                s.edit.values.insert(format!("clip_fx.{clip}.{key}"), value);
            }
        }
    }
    let at = 10 * 1024 + 100;
    let clips = &mut cut.track_mut(t).unwrap().playlist_mut().unwrap().clips;
    clips[0].length = at;
    clips.push(Clip::audio(right, "right", SourceId(900), at, at, 48_000 - at));
    for undone in [false, true] {
        let mut eng = MixEngine::new(48_000.0, 1024);
        let mut heard = Vec::new();
        for b in 0..20 {
            let s = if b < 10 || undone && b > 10 { &whole } else { &cut };
            let mut out = vec![vec![0.0f32; 1024]; 2];
            eng.render(s, b * 1024, 1024, &mut out);
            heard.extend_from_slice(&out[0]);
        }
        let step = heard[5_000..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(step < 0.01, "undone {undone}: a step of {step} in a tone that moves by 0.002 per sample");
    }
}

#[test]
fn consolidate_many_tiny_effect_clips_stays_fast() {
    // Thousands of one-sample clips with effects across a long selection: each one is processed
    // over its own span, not the whole selection.
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 1]] })));
    for i in 0..2000i64 {
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "x", SourceId(900), 0, i * 1000, 1));
        s.edit.values.insert(format!("clip_fx.{}.gain", cid.0), -6.0);
    }
    let start = std::time::Instant::now();
    let out = render_clips(&s, t, Range::new(0, 4_000_000));
    assert!(start.elapsed() < std::time::Duration::from_secs(10), "{:?}", start.elapsed());
    assert!((out[0][1000] - 0.5 * db_to_gain(-6.0)).abs() < 1e-6);
    assert_eq!(out[0][1001], 0.0);
}

/// A plugin that counts its per-block servicing calls (a VST3 delivers queued
/// component↔controller messages in `idle` — #1358).
struct Serviced {
    inner: Box<dyn Plugin>,
    calls: Arc<std::sync::Mutex<usize>>,
}

impl Plugin for Serviced {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn idle(&mut self) {
        *self.calls.lock().unwrap() += 1;
    }
}

#[test]
fn idle_plugins_services_inserts_and_instruments() {
    let (mut s, t) = session_with_dc(0.5, 48_000);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.serviced"));
    let vi = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(vi).unwrap().instrument = Some(Insert::new("clap:test.serviced"));
    let ins_calls = Arc::new(std::sync::Mutex::new(0));
    let vi_calls = Arc::new(std::sync::Mutex::new(0));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![
        PreparedInstance {
            track: t,
            slot: 0,
            id: "clap:test.serviced".into(),
            ch: 1,
            plugin: Box::new(Serviced { inner: soundcraft_dsp::create("gain").unwrap(), calls: Arc::clone(&ins_calls) }),
            values: None,
        },
        PreparedInstance {
            track: vi,
            slot: INSTRUMENT_SLOT,
            id: "clap:test.serviced".into(),
            ch: 2,
            plugin: Box::new(Serviced { inner: soundcraft_dsp::create("gain").unwrap(), calls: Arc::clone(&vi_calls) }),
            values: None,
        },
    ]);
    render_block(&mut eng, &s, 0);
    eng.idle_plugins();
    eng.idle_plugins();
    assert_eq!(*ins_calls.lock().unwrap(), 2, "insert never serviced");
    assert_eq!(*vi_calls.lock().unwrap(), 2, "instrument never serviced");
}

/// A plugin that records whether its first offline servicing or processing came first.
struct RenderOrder {
    inner: Box<dyn Plugin>,
    events: Arc<std::sync::Mutex<Vec<&'static str>>>,
}

impl Plugin for RenderOrder {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn idle(&mut self) {
        self.events.lock().unwrap().push("idle");
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.events.lock().unwrap().push("process");
        self.inner.process(io, frames);
    }
}

#[test]
fn a_fresh_offline_render_services_a_new_plugin_before_its_first_process() {
    let (mut s, t) = session_with_dc(0.5, 512);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("test.render-order"));
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let factory_events = Arc::clone(&events);
    instances::register_test_plugin("test.render-order", move || {
        Box::new(RenderOrder { inner: soundcraft_dsp::create("gain").unwrap(), events: Arc::clone(&factory_events) })
    });
    let _out = render_range(&s, Range::new(0, 512), 512);
    instances::unregister_test_plugin("test.render-order");
    let events = events.lock().unwrap();
    let idle = events.iter().position(|&e| e == "idle");
    let process = events.iter().position(|&e| e == "process");
    assert!(idle.is_some_and(|i| process.is_some_and(|p| i < p)), "events: {events:?}");
}

#[test]
fn an_offline_render_services_an_instrument_between_its_warm_up_and_first_block() {
    let mut s = Session::default();
    let vi = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(vi).unwrap().instrument = Some(Insert::new("clap:test.warm-order"));
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let factory_events = Arc::clone(&events);
    instances::register_test_plugin("clap:test.warm-order", move || {
        Box::new(RenderOrder { inner: soundcraft_dsp::create("gain").unwrap(), events: Arc::clone(&factory_events) })
    });
    let _out = render_range(&s, Range::new(0, 512), 512);
    instances::unregister_test_plugin("clap:test.warm-order");
    let events = events.lock().unwrap();
    // The range is one block, so the last `process` is that block and the ones before it warm-up.
    let first_block = events.iter().rposition(|&e| e == "process").expect("the block was processed");
    assert!(events[..first_block].contains(&"process"), "no warm-up: {events:?}");
    assert_eq!(events[first_block - 1], "idle", "events: {events:?}");
}

#[test]
fn an_offline_render_services_a_plugin_after_its_final_process() {
    let (mut s, t) = session_with_dc(0.5, 512);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("test.render-order"));
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let factory_events = Arc::clone(&events);
    instances::register_test_plugin("test.render-order", move || {
        Box::new(RenderOrder { inner: soundcraft_dsp::create("gain").unwrap(), events: Arc::clone(&factory_events) })
    });
    let _out = render_range(&s, Range::new(0, 512), 512);
    instances::unregister_test_plugin("test.render-order");
    let events = events.lock().unwrap();
    let final_idle = events.iter().rposition(|&e| e == "idle");
    let final_process = events.iter().rposition(|&e| e == "process");
    assert!(final_idle.is_some_and(|i| final_process.is_some_and(|p| i > p)), "events: {events:?}");
}

#[test]
fn a_fader_move_between_blocks_ramps_across_the_next_block() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let mut mixer = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    mixer.render(&s, 0, 512, &mut out);
    let unity = out[0][511];
    assert!(unity > 0.1);
    s.track_mut(t).unwrap().mixer.volume_db = -12.0;
    mixer.render(&s, 512, 512, &mut out);
    let quiet = unity * db_to_gain(-12.0);
    // The block starts at the previous level and ends at the new one, falling steadily.
    assert!((out[0][0] - unity).abs() < 1e-5, "{}", out[0][0]);
    assert!((out[0][511] - quiet).abs() < 1e-5, "{}", out[0][511]);
    assert!(out[0].windows(2).all(|w| w[1] <= w[0]));
    // The level holds once it is reached.
    mixer.render(&s, 1024, 512, &mut out);
    assert!(out[0].iter().all(|x| (x - quiet).abs() < 1e-5));
}

/// While a fader's ride is written, the level that its lane ends on moves with the fader.
#[test]
fn a_ride_that_is_being_written_ramps_like_the_fader() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let mut mixer = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    set_level(&mut s, t, true, 0.0);
    mixer.render(&s, 0, 512, &mut out);
    let unity = out[0][511];
    s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(512, -12.0);
    mixer.render(&s, 512, 512, &mut out);
    assert!((out[0][0] - unity).abs() < 1e-5, "{} from {unity}", out[0][0]);
    assert!((out[0][511] - unity * db_to_gain(-12.0)).abs() < 1e-5, "{}", out[0][511]);
}

/// A ride starts over a curve that still moves: the level goes on from the curve to the ride, on a track and under a VCA
/// Master. A curve that comes to its end by itself plays as it is drawn.
#[test]
fn the_first_block_of_a_ride_goes_on_from_the_curve_it_replaces() {
    let curve = |points: &[(i64, f32)]| points.iter().map(|&(at, value)| soundcraft_model::AutomationPoint { at, value }).collect::<Vec<_>>();
    for vca in [false, true] {
        let (mut s, member, fader) = session_under(TrackKind::Vca);
        let on = if vca { fader } else { member };
        let mut out = vec![vec![0.0; 512]; 2];
        MixEngine::new(48_000.0, 512).render(&s, 0, 512, &mut out);
        let unity = out[0][511];
        let is = |heard: f32, db: f32| assert!((heard - unity * db_to_gain(db)).abs() < 1e-5, "VCA {vca}: {heard}, not at {db} dB");
        // 0.01 dB a sample.
        s.track_mut(on).unwrap().lane_mut(&AutoParam::Volume).points = curve(&[(0, 0.0), (1100, -11.0)]);
        let mut mixer = MixEngine::new(48_000.0, 512);
        for start in [0, 512, 1024] {
            mixer.render(&s, start, 512, &mut out);
            is(out[0][0], -0.01 * start as f32);
            is(out[0][511], (-0.01 * (start + 511) as f32).max(-11.0));
        }
        let mut mixer = MixEngine::new(48_000.0, 512);
        mixer.render(&s, 0, 512, &mut out);
        s.track_mut(on).unwrap().lane_mut(&AutoParam::Volume).points = curve(&[(0, 0.0), (500, -30.0)]);
        mixer.adopt(Vec::new()); // The player hands every edit over like this, and the mixer syncs to it.
        mixer.render(&s, 512, 512, &mut out);
        is(out[0][0], -5.12);
        is(out[0][511], -30.0);
    }
}

/// A steady track under another fader at 0 dB: the Master, or the track's VCA Master.
fn session_under(kind: TrackKind) -> (Session, TrackId, TrackId) {
    let (mut s, member) = session_with_dc(0.5, 4800);
    let fader = s.add_track(kind, ChannelFormat::Stereo, None);
    if kind == TrackKind::Vca {
        s.track_mut(member).unwrap().mixer.vca = Some(fader.0);
    }
    (s, member, fader)
}

fn set_level(s: &mut Session, t: TrackId, automated: bool, db: f32) {
    let track = s.track_mut(t).unwrap();
    if automated {
        track.lane_mut(&AutoParam::Volume).points = vec![soundcraft_model::AutomationPoint { at: 0, value: db }];
    } else {
        track.mixer.volume_db = db;
    }
}

#[test]
fn a_master_or_vca_fader_move_between_blocks_ramps_too() {
    for (kind, automated) in [(TrackKind::Master, false), (TrackKind::Vca, false), (TrackKind::Vca, true)] {
        let (mut s, member, fader) = session_under(kind);
        set_level(&mut s, member, automated, 0.0);
        let mut mixer = MixEngine::new(48_000.0, 512);
        let mut out = vec![vec![0.0; 512]; 2];
        mixer.render(&s, 0, 512, &mut out);
        let unity = out[0][511];
        assert!(unity > 0.1, "{kind:?}: {unity}");
        s.track_mut(fader).unwrap().mixer.volume_db = -12.0;
        mixer.adopt(Vec::new()); // The player hands every edit over like this, and the mixer syncs to it.
        mixer.render(&s, 512, 512, &mut out);
        let quiet = unity * db_to_gain(-12.0);
        assert!((out[0][0] - unity).abs() < 1e-5, "{kind:?}: {}", out[0][0]);
        assert!((out[0][511] - quiet).abs() < 1e-5, "{kind:?}: {}", out[0][511]);
        assert!(out[0].windows(2).all(|w| w[1] <= w[0]), "{kind:?}");
        mixer.render(&s, 1024, 512, &mut out);
        assert!(out[0].iter().all(|x| (x - quiet).abs() < 1e-5), "{kind:?}: the level holds");
    }
}

#[test]
fn a_master_or_vca_fader_moved_before_a_seek_or_a_new_start_starts_at_its_new_level() {
    for kind in [TrackKind::Master, TrackKind::Vca] {
        for next in [2048, 512] {
            let (mut s, _, fader) = session_under(kind);
            let mut mixer = MixEngine::new(48_000.0, 512);
            let mut out = vec![vec![0.0; 512]; 2];
            mixer.render(&s, 0, 512, &mut out);
            let quiet = out[0][511] * db_to_gain(-12.0);
            assert!(quiet > 0.05, "{kind:?}: {quiet}");
            s.track_mut(fader).unwrap().mixer.volume_db = -12.0;
            if next == 512 {
                // Playback was stopped here and goes on where it stopped.
                mixer.reset();
            }
            mixer.render(&s, next, 512, &mut out);
            assert!(out[0].iter().all(|x| (x - quiet).abs() < 1e-5), "{kind:?} at {next}: {}", out[0][0]);
        }
    }
}

#[test]
fn a_level_handed_from_the_vca_to_its_member_during_playback_stays_the_same() {
    for automated in [false, true] {
        let (mut s, member, vca) = session_under(TrackKind::Vca);
        set_level(&mut s, member, automated, 0.0);
        s.track_mut(vca).unwrap().mixer.volume_db = -12.0;
        let mut mixer = MixEngine::new(48_000.0, 512);
        let mut out = vec![vec![0.0; 512]; 2];
        mixer.render(&s, 0, 512, &mut out);
        let before = out[0][511];
        assert!(before > 0.05, "{before}");
        s.track_mut(vca).unwrap().mixer.volume_db = 0.0;
        set_level(&mut s, member, automated, -12.0);
        mixer.render(&s, 512, 512, &mut out);
        let (low, high) = out[0].iter().fold((f32::MAX, f32::MIN), |(low, high), x| (low.min(*x), high.max(*x)));
        assert!(before - low < 1e-5 && high - before < 1e-5, "automated: {automated}, {low} to {high} from {before}");
    }
}

/// The hand-off of *Coalesce VCA Controller Automation*: the member's lane takes the VCA's level on top of its own
/// values, and the VCA goes to 0 dB. The output is what it would have been without the hand-off.
#[test]
fn a_level_handed_to_a_member_with_a_sloping_volume_lane_stays_the_same() {
    let lane = |offset: f32| [(0, 0.0), (4096, -10.0)].map(|(at, value)| soundcraft_model::AutomationPoint { at, value: value + offset }).to_vec();
    let render = |hand_over: bool| {
        let (mut s, member, vca) = session_under(TrackKind::Vca);
        s.track_mut(member).unwrap().lane_mut(&AutoParam::Volume).points = lane(0.0);
        s.track_mut(vca).unwrap().mixer.volume_db = -12.0;
        let mut mixer = MixEngine::new(48_000.0, 512);
        let mut out = vec![vec![0.0; 512]; 2];
        mixer.render(&s, 0, 512, &mut out);
        if hand_over {
            s.track_mut(member).unwrap().lane_mut(&AutoParam::Volume).points = lane(-12.0);
            s.track_mut(vca).unwrap().mixer.volume_db = 0.0;
        }
        mixer.render(&s, 512, 512, &mut out);
        out.swap_remove(0)
    };
    let (kept, handed) = (render(false), render(true));
    assert!(kept[0] > 0.05, "{}", kept[0]);
    assert!(kept.iter().zip(&handed).all(|(a, b)| (a - b).abs() < 1e-5), "{} for {}", handed[0], kept[0]);
}

#[test]
fn a_vca_moved_where_the_automation_of_its_member_jumps_leaves_the_jump_at_its_sample() {
    let (mut s, member, vca) = session_under(TrackKind::Vca);
    s.track_mut(member).unwrap().lane_mut(&AutoParam::Volume).points =
        [(511, 0.0), (512, -20.0)].map(|(at, value)| soundcraft_model::AutomationPoint { at, value }).to_vec();
    let mut mixer = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    mixer.render(&s, 0, 512, &mut out);
    assert!(out[0][511] > 0.1, "{}", out[0][511]);
    let at = [-20.0, -32.0].map(|db| out[0][511] * db_to_gain(db));
    s.track_mut(vca).unwrap().mixer.volume_db = -12.0;
    mixer.render(&s, 512, 512, &mut out);
    assert!((out[0][0] - at[0]).abs() < 1e-5, "{} for {}", out[0][0], at[0]);
    assert!((out[0][511] - at[1]).abs() < 1e-5, "{} for {}", out[0][511], at[1]);
}

/// While stopped, every block is at the playhead again. What automation does behind it isn't reached.
#[test]
fn a_fader_moved_with_an_input_monitored_while_stopped_ramps_from_the_level_at_the_playhead() {
    let (mut s, member, vca) = session_under(TrackKind::Vca);
    let track = s.track_mut(member).unwrap();
    track.mixer.input = Route::Hardware("In 1".into());
    track.mixer.input_monitor = true;
    s.track_mut(vca).unwrap().lane_mut(&AutoParam::Volume).points =
        [(511, 0.0), (512, -20.0)].map(|(at, value)| soundcraft_model::AutomationPoint { at, value }).to_vec();
    let mut mixer = MixEngine::new(48_000.0, 512);
    mixer.monitor_only = true;
    mixer.input = vec![vec![0.25; 512]];
    let mut out = vec![vec![0.0; 512]; 2];
    mixer.render(&s, 0, 512, &mut out);
    let unity = out[0][511];
    assert!(unity > 0.1, "{unity}");
    s.track_mut(member).unwrap().mixer.volume_db = -12.0;
    mixer.render(&s, 0, 512, &mut out);
    assert!((out[0][0] - unity).abs() < 1e-5, "{} for {unity}", out[0][0]);
    assert!((out[0][511] - unity * db_to_gain(-12.0)).abs() < 1e-5, "{}", out[0][511]);
}

#[test]
fn an_empty_block_keeps_a_pending_fader_ramp() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let mut mixer = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    mixer.render(&s, 0, 512, &mut out);
    let unity = out[0][511];
    s.track_mut(t).unwrap().mixer.volume_db = -12.0;
    mixer.render(&s, 512, 0, &mut out);
    mixer.render(&s, 512, 512, &mut out);
    assert!((out[0][0] - unity).abs() < 1e-5, "{}", out[0][0]);
    assert!((out[0][511] - unity * db_to_gain(-12.0)).abs() < 1e-5, "{}", out[0][511]);
}

#[test]
fn a_fader_move_before_a_one_frame_block_takes_effect_in_that_frame() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let mut mixer = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    mixer.render(&s, 0, 512, &mut out);
    let quiet = out[0][511] * db_to_gain(-12.0);
    s.track_mut(t).unwrap().mixer.volume_db = -12.0;
    mixer.render(&s, 512, 1, &mut out);
    assert!((out[0][0] - quiet).abs() < 1e-5, "the one frame is at the new level: {}", out[0][0]);
    // The next block holds the new level rather than ramping again or stepping.
    mixer.render(&s, 513, 512, &mut out);
    assert!(out[0].iter().all(|x| (x - quiet).abs() < 1e-5), "{}", out[0][0]);
}

#[test]
fn a_fader_moved_before_a_seek_starts_at_its_new_level() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    let mut mixer = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    mixer.render(&s, 0, 512, &mut out);
    let quiet = out[0][511] * db_to_gain(-12.0);
    s.track_mut(t).unwrap().mixer.volume_db = -12.0;
    mixer.render(&s, 2048, 512, &mut out);
    assert!(out[0].iter().all(|x| (x - quiet).abs() < 1e-5), "{}", out[0][0]);
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// Renders `blocks` stopped blocks, the events in the first one, and returns the last block's peak.
fn live_peak(eng: &mut MixEngine, s: &Session, events: &[(u8, u8, u8)], blocks: usize) -> f32 {
    let mut out = vec![vec![0.0f32; 512]; 2];
    eng.monitor_only = true;
    eng.midi.clear();
    eng.midi.extend(events.iter().map(|&(status, data1, data2)| LiveMidi { offset: 0, port: 0, status, data1, data2, echo: false }));
    for _ in 0..blocks {
        eng.render(s, 0, 512, &mut out);
        eng.midi.clear();
        eng.midi_lost = 0;
    }
    peak(&out[0])
}

#[test]
fn live_midi_plays_record_enabled_instruments_while_stopped() {
    let mut s = synth_session(-6.0);
    let t = s.tracks[0].id;
    let mut eng = MixEngine::new(48_000.0, 512);
    // Not record-enabled: the keyboard is not heard, and neither is the clip while stopped.
    assert_eq!(live_peak(&mut eng, &s, &[(0x90, 60, 100)], 8), 0.0);
    s.track_mut(t).unwrap().mixer.record_arm = true;
    assert!(live_peak(&mut eng, &s, &[(0x90, 60, 100)], 8) > 0.01, "a held key sounds");
    assert!(live_peak(&mut eng, &s, &[], 40) > 0.01, "and keeps sounding: a stopped transport is not a seek");
    // The sustain pedal holds the note past its note-off (a note-on with velocity 0 here).
    assert!(live_peak(&mut eng, &s, &[(0xB0, 64, 127), (0x90, 60, 0)], 40) > 0.01);
    assert!(live_peak(&mut eng, &s, &[(0xB0, 64, 0)], 400) < 1e-4, "pedal up releases it");
    // Taking the track out of record releases a held key.
    assert!(live_peak(&mut eng, &s, &[(0x91, 64, 100)], 8) > 0.01);
    s.track_mut(t).unwrap().mixer.record_arm = false;
    assert!(live_peak(&mut eng, &s, &[], 400) < 1e-4);
}

/// Renders `blocks` stopped blocks with the auditions in the first one and returns the last
/// block's peak.
fn audition_peak(eng: &mut MixEngine, s: &Session, auditions: &[Audition], blocks: usize) -> f32 {
    let mut out = vec![vec![0.0f32; 512]; 2];
    eng.monitor_only = true;
    eng.audition.clear();
    eng.audition.extend_from_slice(auditions);
    for _ in 0..blocks {
        eng.render(s, 0, 512, &mut out);
        eng.audition.clear();
        eng.audition_lost = false;
    }
    peak(&out[0])
}

#[test]
fn an_audition_sounds_on_a_track_that_is_neither_armed_nor_monitored() {
    let s = synth_session(-6.0);
    let t = s.tracks[0].id;
    assert!(!midi_thru(&s, &s.tracks[0]), "the track does not take live input");
    let on = |note| Audition { track: t, event: AuditionEvent::On { note, velocity: 100 } };
    let off = |note| Audition { track: t, event: AuditionEvent::Off { note } };
    let mut eng = MixEngine::new(48_000.0, 512);
    assert!(audition_peak(&mut eng, &s, &[on(60)], 8) > 0.01, "the auditioned note sounds while stopped");
    assert!(audition_peak(&mut eng, &s, &[], 40) > 0.01, "and is held until its release");
    assert!(eng.auditioning());
    assert!(audition_peak(&mut eng, &s, &[off(60)], 400) < 1e-4, "its release ends it");
    // The tail is over: the stopped engine has nothing to render for it any more.
    assert!(!eng.auditioning());
    // An audition for another track leaves this one silent.
    let other = Audition { track: soundcraft_model::TrackId(t.0 + 1000), event: AuditionEvent::On { note: 60, velocity: 100 } };
    assert_eq!(audition_peak(&mut eng, &s, &[other], 8), 0.0);
}

#[test]
fn a_long_release_rings_out_past_the_audition_tail_then_the_instrument_is_reset() {
    // Unarmed, and record-enabled with no device playing it: the same watch for both.
    for armed in [false, true] {
        let mut s = synth_session(-6.0);
        let t = s.tracks[0].id;
        s.track_mut(t).unwrap().mixer.record_arm = armed;
        // A ten-second release: still well heard when the three-second tail is over.
        s.track_mut(t).unwrap().instrument.as_mut().unwrap().params.insert("amp_release".into(), 10_000.0);
        assert_eq!(midi_thru(&s, &s.tracks[0]), armed);
        let on = Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } };
        let off = Audition { track: t, event: AuditionEvent::Off { note: 60 } };
        let mut eng = MixEngine::new(48_000.0, 512);
        audition_peak(&mut eng, &s, &[on], 40);
        let blocks = |secs: f64| (secs * 48_000.0 / 512.0) as usize;
        let past_tail = audition_peak(&mut eng, &s, &[off], blocks(AUDITION_TAIL_SECS + 1.0));
        assert!(past_tail > 1e-3, "armed {armed}: the release is still rendered after the tail: {past_tail}");
        assert!(eng.auditioning(), "armed {armed}: and the host keeps rendering for it");
        // It goes on until it has been silent a while, then the stopped engine rests.
        let mut rendered = 0;
        while eng.auditioning() {
            audition_peak(&mut eng, &s, &[], 1);
            rendered += 1;
            assert!(rendered < blocks(AUDITION_RING_CAP_SECS + 1.0), "armed {armed}: the release ends");
        }
        assert!(rendered > blocks(AUDITION_QUIET_SECS), "armed {armed}: it rang on past the tail");
        // Nothing is left in the instrument: rendering again (an armed track does) is silent.
        let after = audition_peak(&mut eng, &s, &[], 4);
        assert!(after <= AUDITION_SILENT, "armed {armed}: no voice is left to sound again ({after})");
    }
}

/// A reverb fed by an auditioned note is heard long after the instrument is silent, on the track
/// itself or on the aux it sends to. It must not be frozen there and go on with the next audition.
#[test]
fn a_reverb_after_the_instrument_rings_out_and_is_not_resumed_by_the_next_audition() {
    for on_aux in [false, true] {
        let mut s = synth_session(-6.0);
        let t = s.tracks[0].id;
        let mut plate = Insert::new("plate_reverb");
        plate.params.insert("decay".into(), 10.0);
        plate.params.insert("mix".into(), 100.0);
        if on_aux {
            let bus = s.add_bus("Verb", ChannelFormat::Stereo);
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
            let aux = s.track_mut(aux).unwrap();
            aux.mixer.input = Route::Bus(bus);
            aux.mixer.inserts[0] = Some(plate);
            let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
            send.level_db = 0.0;
            s.track_mut(t).unwrap().mixer.sends[0] = Some(send);
        } else {
            s.track_mut(t).unwrap().mixer.inserts[0] = Some(plate);
        }
        let on = Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } };
        let off = Audition { track: t, event: AuditionEvent::Off { note: 60 } };
        let mut eng = MixEngine::new(48_000.0, 512);
        let blocks = |secs: f64| (secs * 48_000.0 / 512.0) as usize;
        audition_peak(&mut eng, &s, &[on], 40);
        let past_tail = audition_peak(&mut eng, &s, &[off], blocks(AUDITION_TAIL_SECS + AUDITION_QUIET_SECS * 4.0));
        assert!(past_tail > AUDITION_SILENT * 10.0, "aux {on_aux}: the reverb is still heard: {past_tail}");
        assert!(eng.auditioning(), "aux {on_aux}: so the host keeps rendering it");
        let mut rendered = 0;
        while eng.auditioning() {
            audition_peak(&mut eng, &s, &[], 1);
            rendered += 1;
            assert!(rendered < blocks(AUDITION_RING_CAP_SECS + 1.0), "aux {on_aux}: the reverb ends");
        }
        // What the next audition's first block would resume: an event that strikes nothing.
        let next = audition_peak(&mut eng, &s, &[Audition { track: t, event: AuditionEvent::AllOff }], 1);
        assert!(next <= AUDITION_SILENT * 2.0, "aux {on_aux}: the old reverb plays on with the next audition ({next})");
    }
}

/// An instrument whose released note rings for four seconds, whatever its controllers; it logs
/// the MIDI it is sent, and a reset as `[0xFF, 0, 0]`.
struct Ringer {
    inner: Box<dyn Plugin>,
    held: bool,
    ring: usize,
    log: Arc<std::sync::Mutex<Vec<[u8; 3]>>>,
}

impl Plugin for Ringer {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        (self.held, self.ring) = (false, 0);
        self.log.lock().unwrap().push([0xFF, 0, 0]);
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let level = if self.held || self.ring > 0 { 0.5 } else { 0.0 };
        io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = level));
        if !self.held {
            self.ring = self.ring.saturating_sub(frames);
        }
    }
    fn note_on(&mut self, _: usize, _: u8, _: u8) {
        self.held = true;
    }
    fn note_off(&mut self, _: usize, _: u8) {
        (self.held, self.ring) = (false, 4 * 48_000);
    }
    fn all_notes_off(&mut self) {
        self.held = false;
    }
    fn midi(&mut self, _: usize, msg: [u8; 3]) {
        self.log.lock().unwrap().push(msg);
    }
}

/// A session with one instrument track playing a [`Ringer`], and an engine that has it.
fn ringer_session(armed: bool) -> (Session, TrackId, MixEngine, Arc<std::sync::Mutex<Vec<[u8; 3]>>>) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.ringer"));
    s.track_mut(t).unwrap().mixer.record_arm = armed;
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ringer = Ringer { inner: soundcraft_dsp::create("gain").unwrap(), held: false, ring: 0, log: Arc::clone(&log) };
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance {
        track: t,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.ringer".into(),
        ch: 2,
        plugin: Box::new(ringer),
        values: None,
    }]);
    (s, t, eng, log)
}

#[test]
fn a_held_bend_is_sent_again_after_the_ringing_reset() {
    let (s, t, mut eng, log) = ringer_session(true);
    let on = Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } };
    let off = Audition { track: t, event: AuditionEvent::Off { note: 60 } };
    // A device bends up and holds it; the editor sounds a note and lets go.
    let bend = [0xE0, 0, 0x60];
    live_peak(&mut eng, &s, &[(bend[0], bend[1], bend[2])], 1);
    audition_peak(&mut eng, &s, &[on], 4);
    audition_peak(&mut eng, &s, &[off], 1);
    let mut blocks = 0;
    while eng.auditioning() {
        audition_peak(&mut eng, &s, &[], 1);
        blocks += 1;
        assert!(blocks < 48_000 * 40 / 512, "the ring ends");
    }
    // The blocks after it are monitored too (the track is record-enabled): nothing in them
    // undoes the bend.
    audition_peak(&mut eng, &s, &[], 4);
    let log = log.lock().unwrap();
    let reset = log.iter().rposition(|m| *m == [0xFF, 0, 0]).expect("the ring ended with a reset");
    let after = &log[reset..];
    let bent = after.iter().rposition(|m| *m == bend).expect("the bend still held is sent again after the reset");
    assert!(
        !after[bent..].iter().any(|m| *m == [0xB0, 121, 0] || m[0] & 0xF0 == 0xE0 && *m != bend),
        "and nothing after it resets the controllers or moves the bend: {after:?}"
    );
}

#[test]
fn a_held_bend_comes_back_with_a_track_made_inactive_while_its_audition_rang() {
    let (mut s, t, mut eng, log) = ringer_session(true);
    let on = Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } };
    let off = Audition { track: t, event: AuditionEvent::Off { note: 60 } };
    let bend = [0xE0, 0, 0x60];
    live_peak(&mut eng, &s, &[(bend[0], bend[1], bend[2])], 1);
    audition_peak(&mut eng, &s, &[on], 4);
    audition_peak(&mut eng, &s, &[off], 1);
    log.lock().unwrap().clear();
    s.track_mut(t).unwrap().inactive = true;
    audition_peak(&mut eng, &s, &[], 2);
    assert!(log.lock().unwrap().contains(&[0xFF, 0, 0]), "the release still ringing goes with a reset");
    // Active again, with the device's bend held as before and nothing new from it.
    s.track_mut(t).unwrap().inactive = false;
    audition_peak(&mut eng, &s, &[], 2);
    let log = log.lock().unwrap();
    let last = log.iter().rfind(|m| m[0] & 0xF0 == 0xE0 || **m == [0xFF, 0, 0] || **m == [0xB0, 121, 0]);
    assert_eq!(last, Some(&bend), "the bend is what the instrument was told last: {log:?}");
}

#[test]
fn a_release_playback_runs_to_its_end_on_rings_out_then_resets() {
    let (s, t, mut eng, log) = ringer_session(false);
    let on = Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } };
    let off = Audition { track: t, event: AuditionEvent::Off { note: 60 } };
    let (mut out, mut pos) = (vec![vec![0.0f32; 512]; 2], 0i64);
    let mut play = |eng: &mut MixEngine, auditions: &[Audition], blocks: usize| {
        eng.monitor_only = false;
        eng.audition.clear();
        eng.audition.extend_from_slice(auditions);
        for _ in 0..blocks {
            eng.render(&s, pos, 512, &mut out);
            eng.audition.clear();
            pos += 512;
        }
    };
    // Released while playing, and the playback reaches its end a second later: no Stop, no reset.
    play(&mut eng, &[on], 4);
    play(&mut eng, &[off], 48_000 / 512);
    assert!(eng.auditioning(), "the release is still watched when playback ends");
    let mut blocks = 0;
    while eng.auditioning() {
        audition_peak(&mut eng, &s, &[], 1);
        blocks += 1;
        assert!(blocks < 48_000 * 40 / 512, "the ring ends");
    }
    assert!(log.lock().unwrap().contains(&[0xFF, 0, 0]), "stopped, it rang out and the instrument was reset");
    // Nothing is left to sound with the next audition: a new note's release is the only ring.
    let first = audition_peak(&mut eng, &s, &[Audition { track: t, event: AuditionEvent::AllOff }], 1);
    assert!(first <= AUDITION_SILENT, "no frozen voice resumes ({first})");
}

#[test]
fn an_auditioned_note_outlasts_a_device_release_and_ends_with_all_off_or_a_loss() {
    let mut s = synth_session(-6.0);
    let t = s.tracks[0].id;
    s.track_mut(t).unwrap().mixer.record_arm = true;
    let on = Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } };
    let mut eng = MixEngine::new(48_000.0, 512);
    audition_peak(&mut eng, &s, &[on], 4);
    // A keyboard plays the same pitch and lets go: the audition still holds it.
    live_peak(&mut eng, &s, &[(0x90, 60, 100)], 4);
    assert!(live_peak(&mut eng, &s, &[(0x80, 60, 0)], 40) > 0.01, "the device's release cut the audition");
    // The track stops taking live input: what the device held goes, the audition stays.
    s.track_mut(t).unwrap().mixer.record_arm = false;
    assert!(audition_peak(&mut eng, &s, &[], 40) > 0.01, "leaving record cut the audition");
    assert!(audition_peak(&mut eng, &s, &[Audition { track: t, event: AuditionEvent::AllOff }], 400) < 1e-4, "all off releases it");
    // Dropped auditions release what is held, as their release may be among them.
    audition_peak(&mut eng, &s, &[on], 4);
    eng.audition_lost = true;
    assert!(audition_peak(&mut eng, &s, &[], 400) < 1e-4, "a loss leaves the audition held");
}

#[test]
fn hostile_auditions_stay_in_range_and_a_stop_ends_what_they_hold() {
    let s = synth_session(-6.0);
    let t = s.tracks[0].id;
    let mut eng = MixEngine::new(48_000.0, 512);
    // Out-of-range bytes are masked; a release of a note never auditioned does nothing.
    let hostile = [
        Audition { track: t, event: AuditionEvent::On { note: 0xFF, velocity: 0 } },
        Audition { track: t, event: AuditionEvent::Off { note: 200 } },
        Audition { track: t, event: AuditionEvent::Off { note: 61 } },
    ];
    audition_peak(&mut eng, &s, &hostile, 4);
    // A stop silences the instrument and forgets the audition; its late release is harmless.
    eng.reset();
    let late = [Audition { track: t, event: AuditionEvent::Off { note: 0x7F } }];
    assert!(audition_peak(&mut eng, &s, &late, 400) < 1e-4);
    assert!(!eng.auditioning());
}

#[test]
fn an_audition_that_starts_as_a_clip_note_ends_outlasts_the_clips_note_off() {
    // The clip plays C4 (60) from 0 to 24 000 samples: its note-off falls in block 46.
    let s = synth_session(-6.0);
    let t = s.tracks[0].id;
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0f32; 512]; 2];
    eng.monitor_only = false;
    let mut play = |eng: &mut MixEngine, blocks: std::ops::Range<i64>, at: i64, event: AuditionEvent| {
        for b in blocks {
            eng.audition.clear();
            if b == at {
                eng.audition.push(Audition { track: t, event });
            }
            eng.render(&s, b * 512, 512, &mut out);
        }
        eng.audition.clear();
        peak(&out[0])
    };
    let on = AuditionEvent::On { note: 60, velocity: 100 };
    assert!(play(&mut eng, 0..200, 46, on) > 0.01, "the clip's note-off later in the block ended the audition");
    assert!(play(&mut eng, 200..600, 200, AuditionEvent::Off { note: 60 }) < 1e-4, "its own release ends it");
}

#[test]
fn an_audition_released_in_the_block_of_the_clips_note_off_lets_the_clip_end_its_note() {
    // The clip plays C4 (60) from 0 to 24 000 samples: its note-off falls 448 frames into block 46.
    let s = synth_session(-6.0);
    let t = s.tracks[0].id;
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0f32; 512]; 2];
    eng.monitor_only = false;
    for b in 0..47i64 {
        eng.audition.clear();
        match b {
            10 => eng.audition.push(Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } }),
            46 => eng.audition.push(Audition { track: t, event: AuditionEvent::Off { note: 60 } }),
            _ => {}
        }
        eng.render(&s, b * 512, 512, &mut out);
    }
    eng.audition.clear();
    assert!(peak(&out[0][..400]) > 0.01, "the audition's release cut the clip's note before its note-off");
    for b in 47..600i64 {
        eng.render(&s, b * 512, 512, &mut out);
    }
    assert!(peak(&out[0]) < 1e-4, "the clip's note-off in the release's block did not end the note");
    // Playback renders every block, so the audition's watch waits; stopped (here, as at the
    // playback's end, without a reset) it ends once the instrument has been silent a while.
    eng.monitor_only = true;
    for _ in 0..=(AUDITION_QUIET_SECS * 48_000.0 / 512.0) as usize + 1 {
        eng.render(&s, 600 * 512, 512, &mut out);
    }
    assert!(!eng.auditioning());
}

#[test]
fn an_audition_started_in_the_block_of_a_device_release_outlasts_it() {
    let mut s = synth_session(-6.0);
    let t = s.tracks[0].id;
    s.track_mut(t).unwrap().mixer.record_arm = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    // A keyboard holds C4; in one block the editor auditions C4 and the keyboard lets go of it.
    live_peak(&mut eng, &s, &[(0x90, 60, 100)], 4);
    eng.audition.clear();
    eng.audition.push(Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } });
    eng.midi.clear();
    eng.midi.push(LiveMidi { offset: 100, port: 0, status: 0x80, data1: 60, data2: 0, echo: false });
    let mut out = vec![vec![0.0f32; 512]; 2];
    eng.render(&s, 0, 512, &mut out);
    eng.audition.clear();
    eng.midi.clear();
    assert!(audition_peak(&mut eng, &s, &[], 40) > 0.01, "the device's release in the same block cut the audition");
    assert!(audition_peak(&mut eng, &s, &[Audition { track: t, event: AuditionEvent::Off { note: 60 } }], 400) < 1e-4, "its own release ends it");
}

#[test]
fn a_release_reaches_an_audition_on_a_track_made_inactive() {
    let mut s = synth_session(-6.0);
    let t = s.tracks[0].id;
    let mut eng = MixEngine::new(48_000.0, 512);
    audition_peak(&mut eng, &s, &[Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } }], 4);
    s.track_mut(t).unwrap().inactive = true;
    audition_peak(&mut eng, &s, &[Audition { track: t, event: AuditionEvent::Off { note: 60 } }], 2);
    assert!(!eng.auditioning(), "the engine goes on rendering for a release the track never took");
    // Active again, the instrument holds no note.
    s.track_mut(t).unwrap().inactive = false;
    assert!(audition_peak(&mut eng, &s, &[], 400) < 1e-4, "the note came back with the track");
}

/// The reverb is on an aux that returns to a named output path, so the main mix doesn't have it.
#[test]
fn a_reverb_on_an_output_path_rings_out_after_an_audition() {
    let mut s = synth_session(-6.0);
    let t = s.tracks[0].id;
    s.outputs.push(soundcraft_model::OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let mixer = &mut s.track_mut(aux).unwrap().mixer;
    (mixer.input, mixer.output) = (Route::Bus(bus), Route::Hardware("Phones".into()));
    let mut plate = Insert::new("plate_reverb");
    plate.params.insert("decay".into(), 10.0);
    plate.params.insert("mix".into(), 100.0);
    mixer.inserts[0] = Some(plate);
    s.track_mut(t).unwrap().mixer.sends[0] = Some(soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Bus(bus)) });
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_hardware_channels(4);
    audition_peak(&mut eng, &s, &[Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } }], 40);
    audition_peak(&mut eng, &s, &[Audition { track: t, event: AuditionEvent::Off { note: 60 } }], 1);
    let mut last = 1.0;
    while eng.auditioning() {
        audition_peak(&mut eng, &s, &[], 1);
        last = peak(&eng.hardware_output()[2]);
    }
    assert!(last <= AUDITION_SILENT, "the reverb is cut at {last}");
}

#[test]
fn options_midi_thru_off_silences_live_input_and_releases_held_keys() {
    let mut s = synth_session(-6.0);
    let t = s.tracks[0].id;
    s.track_mut(t).unwrap().mixer.record_arm = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    assert!(live_peak(&mut eng, &s, &[(0x90, 60, 100)], 8) > 0.01, "a held key sounds with MIDI Thru on (the default)");
    s.edit.set_flag(crate::NO_MIDI_THRU, true);
    assert!(live_peak(&mut eng, &s, &[], 400) < 1e-4, "switching MIDI Thru off releases it");
    assert_eq!(live_peak(&mut eng, &s, &[(0x90, 62, 100)], 8), 0.0, "and the keyboard is not heard");
    s.edit.set_flag(crate::NO_MIDI_THRU, false);
    assert!(live_peak(&mut eng, &s, &[(0x90, 64, 100)], 8) > 0.01);
}

#[test]
fn live_midi_honours_the_track_input_device_and_channel() {
    let mut s = synth_session(-6.0);
    let t = s.tracks[0].id;
    let ports = Arc::new(MidiPorts::default());
    ports.assign("Keys");
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.midi_ports = Some(Arc::clone(&ports));
    let tr = s.track_mut(t).unwrap();
    tr.mixer.input_monitor = true;
    tr.mixer.input = soundcraft_model::MidiInput { device: Some("Pad"), channel: None }.route();
    assert_eq!(live_peak(&mut eng, &s, &[(0x90, 60, 100)], 8), 0.0, "another device");
    s.track_mut(t).unwrap().mixer.input = soundcraft_model::MidiInput { device: Some("Keys"), channel: Some(1) }.route();
    assert_eq!(live_peak(&mut eng, &s, &[(0x90, 60, 100)], 8), 0.0, "another channel");
    assert!(live_peak(&mut eng, &s, &[(0x91, 60, 100)], 8) > 0.01);
}

#[test]
fn live_midi_sounds_on_top_of_the_clips_during_playback() {
    let mut s = synth_session(-6.0);
    s.tracks[0].mixer.record_arm = true;
    let render = |events: &[LiveMidi]| {
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut all = Vec::new();
        for b in 0..80 {
            eng.midi.clear();
            if b == 60 {
                eng.midi.extend_from_slice(events);
            }
            eng.render(&s, b * 512, 512, &mut out);
            all.extend_from_slice(&out[0]);
        }
        all
    };
    let (dry, played) = (render(&[]), render(&[LiveMidi { offset: 100, port: 0, status: 0x90, data1: 72, data2: 110, echo: false }]));
    // The clip's note ends at 24 000 samples; block 60 starts at 30 720.
    assert_eq!(dry[..30_720 + 100], played[..30_720 + 100], "nothing changes before the key goes down");
    assert!(peak(&played[31_000..]) > peak(&dry[31_000..]) + 0.01);
}

#[test]
fn a_port_that_lost_events_lets_go_of_its_held_key_and_pedal() {
    let mut s = synth_session(-6.0);
    s.tracks[0].mixer.record_arm = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    // A key and the pedal are down, then the queue drops the releases.
    assert!(live_peak(&mut eng, &s, &[(0xB0, 64, 127), (0x90, 60, 100), (0x90, 64, 100), (0x80, 64, 0)], 8) > 0.01);
    eng.midi_lost = midi_port_bit(7);
    assert!(live_peak(&mut eng, &s, &[], 40) > 0.01, "another port's loss leaves them alone");
    eng.midi_lost = midi_port_bit(0);
    assert!(live_peak(&mut eng, &s, &[], 400) < 1e-4, "nothing is left sounding");
    // The pedal went with them: a new note ends at its note-off.
    assert!(live_peak(&mut eng, &s, &[(0x90, 60, 100)], 8) > 0.01);
    assert!(live_peak(&mut eng, &s, &[(0x80, 60, 0)], 400) < 1e-4);
}

/// A record-enabled instrument track whose instrument writes down the MIDI messages it gets.
fn ears_session() -> (Session, TrackId, MixEngine, Arc<std::sync::Mutex<Vec<(usize, [u8; 3])>>>) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let tr = s.track_mut(t).unwrap();
    tr.instrument = Some(Insert::new("clap:test.ears"));
    tr.mixer.record_arm = true;
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ears = Ears { inner: soundcraft_dsp::create("gain").unwrap(), heard: Arc::clone(&heard) };
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance { track: t, slot: INSTRUMENT_SLOT, id: "clap:test.ears".into(), ch: 2, plugin: Box::new(ears), values: None }]);
    (s, t, eng, heard)
}

#[test]
fn live_controllers_bend_aftertouch_and_program_reach_the_instrument_at_their_offsets() {
    let (mut s, t, mut eng, heard) = ears_session();
    let ev = |offset, status, data1, data2| LiveMidi { offset, port: 0, status, data1, data2, echo: false };
    eng.midi.extend([
        ev(10, 0xB3, 1, 90),       // mod wheel on channel 4: the channel is dropped
        ev(200, 0xE0, 0x7F, 0x7F), // pitch bend, full up
        ev(300, 0xD0, 55, 99),     // channel pressure: one data byte
        ev(301, 0xA0, 60, 70),     // poly pressure
        ev(400, 0xC1, 0xFF, 0xFF), // program change; a data byte above 127 is masked
        ev(410, 0xB0, 64, 127),    // sustain: handled by the host, not passed on
        ev(420, 0xB0, 123, 0),     // all notes off: handled by the host
        ev(430, 0xB0, 126, 0),     // another channel mode message: not passed on
        ev(440, 0xF8, 0, 0),       // not a channel message
        ev(9_999, 0xB0, 7, 100),   // an offset past the block lands on its last sample
    ]);
    render_block(&mut eng, &s, 0);
    let mut want: Vec<_> = (0..16u8).map(|channel| (0, [0xB0 | channel, 121, 0])).collect();
    want.extend([
        (10, [0xB0, 1, 90]),
        (200, [0xE0, 0x7F, 0x7F]),
        (300, [0xD0, 55, 0]),
        (301, [0xA0, 60, 70]),
        (400, [0xC0, 0x7F, 0]),
        (511, [0xB0, 7, 100]),
    ]);
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), want);
    // Out of record: the controllers go back to what the clips say (a reset; there are none).
    // The reset leaves the volume the device set, so that goes back to MIDI's default.
    eng.midi.clear();
    s.track_mut(t).unwrap().mixer.record_arm = false;
    render_block(&mut eng, &s, 512);
    assert!(heard.lock().unwrap().is_empty());
    render_block(&mut eng, &s, 1024);
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(0, [0xB0, 121, 0]), (0, [0xB0, 7, 100])]);
    render_block(&mut eng, &s, 1536);
    assert!(heard.lock().unwrap().is_empty(), "once");
}

/// One playing block at `pos` with `events`; the left channel.
fn live_block(eng: &mut MixEngine, s: &Session, pos: i64, events: &[(u32, u8, u8, u8)]) -> Vec<f32> {
    let mut out = vec![vec![0.0f32; 512]; 2];
    eng.monitor_only = false;
    eng.midi.clear();
    eng.midi.extend(events.iter().map(|&(offset, status, data1, data2)| LiveMidi { offset, port: 0, status, data1, data2, echo: false }));
    eng.render(s, pos, 512, &mut out);
    eng.midi.clear();
    out.swap_remove(0)
}

/// A record-enabled synth track with no clips.
fn live_synth_session() -> Session {
    let mut s = synth_session(-6.0);
    s.tracks[0].playlist_mut().unwrap().clips.clear();
    s.tracks[0].mixer.record_arm = true;
    s
}

#[test]
fn several_live_events_in_one_block_play_in_order_at_their_offsets() {
    let s = live_synth_session();
    let mut eng = MixEngine::new(48_000.0, 512);
    // The note starts at its offset, not at the start of the block.
    let out = live_block(&mut eng, &s, 0, &[(300, 0x90, 60, 100)]);
    assert!(out[..300].iter().all(|x| *x == 0.0), "silent before the key goes down");
    assert!(peak(&out[300..]) > 0.001);
    // On and off in one block: the note ends. The tail is over well within a second.
    let mut eng = MixEngine::new(48_000.0, 512);
    live_block(&mut eng, &s, 0, &[(100, 0x90, 60, 100), (400, 0x80, 60, 0)]);
    let tail = (1..100).map(|b| peak(&live_block(&mut eng, &s, b * 512, &[]))).last().unwrap();
    assert!(tail < 1e-4, "{tail}");
    // A release that comes before the key goes down does not end the note that follows.
    let mut eng = MixEngine::new(48_000.0, 512);
    live_block(&mut eng, &s, 0, &[(100, 0x80, 60, 0), (400, 0x90, 60, 100)]);
    let held = (1..100).map(|b| peak(&live_block(&mut eng, &s, b * 512, &[]))).last().unwrap();
    assert!(held > 0.01, "{held}");
    // An offset past the block still plays, in this block.
    let mut eng = MixEngine::new(48_000.0, 512);
    live_block(&mut eng, &s, 0, &[(u32::MAX, 0x90, 60, 100)]);
    assert!(peak(&live_block(&mut eng, &s, 512, &[])) > 0.001);
}

#[test]
fn a_seek_and_a_stop_silence_live_notes() {
    let s = live_synth_session();
    let quiet_after = |then: &dyn Fn(&mut MixEngine) -> i64| {
        let mut eng = MixEngine::new(48_000.0, 512);
        live_block(&mut eng, &s, 0, &[(0, 0xB0, 64, 127), (0, 0x90, 60, 100)]);
        assert!(peak(&live_block(&mut eng, &s, 512, &[])) > 0.01);
        let pos = then(&mut eng);
        (0..100).map(|b| peak(&live_block(&mut eng, &s, pos + b * 512, &[]))).last().unwrap()
    };
    // Playing on: the key and the pedal keep the note.
    assert!(quiet_after(&|_| 1024) > 0.01);
    // A seek (the next block is somewhere else) and a transport reset end it, pedal or not.
    assert!(quiet_after(&|_| 480_000) < 1e-4, "seek");
    assert!(
        quiet_after(&|eng| {
            eng.reset();
            1024
        }) < 1e-4,
        "stop"
    );
}

#[test]
fn muted_inactive_and_solo_shaded_tracks_do_not_sound_live_input() {
    let level = |change: &dyn Fn(&mut Session)| {
        let mut s = live_synth_session();
        change(&mut s);
        let mut eng = MixEngine::new(48_000.0, 512);
        live_block(&mut eng, &s, 0, &[(0, 0x90, 60, 100)]);
        peak(&live_block(&mut eng, &s, 512, &[]))
    };
    assert!(level(&|_| {}) > 0.01);
    assert_eq!(level(&|s| s.tracks[0].mixer.mute = true), 0.0, "muted");
    assert_eq!(level(&|s| s.tracks[0].inactive = true), 0.0, "inactive");
    assert_eq!(
        level(&|s| {
            let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            s.track_mut(other).unwrap().mixer.solo = true;
        }),
        0.0,
        "another track is soloed"
    );
    // A track taken out of record with a key down and put back has no note left over.
    let mut s = live_synth_session();
    let mut eng = MixEngine::new(48_000.0, 512);
    live_block(&mut eng, &s, 0, &[(0, 0x90, 60, 100)]);
    s.tracks[0].mixer.record_arm = false;
    live_block(&mut eng, &s, 512, &[]);
    s.tracks[0].mixer.record_arm = true;
    let tail = (2..100).map(|b| peak(&live_block(&mut eng, &s, b * 512, &[]))).last().unwrap();
    assert!(tail < 1e-4, "{tail}");
}

/// The peak of each of `blocks` playing blocks from `first`, with `events` in block `at`.
fn live_levels(eng: &mut MixEngine, s: &Session, first: i64, blocks: i64, at: i64, events: &[(u32, u8, u8, u8)]) -> Vec<f32> {
    (first..first + blocks).map(|b| peak(&live_block(eng, s, b * 512, if b == at { events } else { &[] }))).collect()
}

#[test]
fn a_clip_note_and_a_live_key_on_one_pitch_do_not_cut_each_other() {
    // The clip plays C4 (60) from 0 to 24 000 samples: blocks 0 to 46.
    let mut s = synth_session(-6.0);
    s.tracks[0].mixer.record_arm = true;
    // The key goes down during the clip's note and stays down past its end: it keeps sounding.
    let mut eng = MixEngine::new(48_000.0, 512);
    let levels = live_levels(&mut eng, &s, 0, 200, 20, &[(0, 0x90, 60, 100)]);
    assert!(levels[199] > 0.01, "the clip's note-off silenced the key that is still down: {}", levels[199]);
    // The key's release then ends it.
    let after = live_levels(&mut eng, &s, 200, 200, 200, &[(0, 0x80, 60, 0)]);
    assert!(after[199] < 1e-4, "{}", after[199]);
    // The other way round: a key pressed and released during the clip's note does not cut it.
    let mut eng = MixEngine::new(48_000.0, 512);
    live_levels(&mut eng, &s, 0, 10, 5, &[(0, 0x90, 60, 100)]);
    let during = live_levels(&mut eng, &s, 10, 30, 10, &[(0, 0x80, 60, 0)]);
    assert!(during[29] > 0.01, "the live release cut the clip's note: {}", during[29]);
    // And the clip's own note-off ends it on time.
    let end = live_levels(&mut eng, &s, 40, 160, -1, &[]);
    assert!(end[159] < 1e-4, "{}", end[159]);
    // Another pitch is not affected by any of this.
    let mut eng = MixEngine::new(48_000.0, 512);
    live_levels(&mut eng, &s, 0, 60, 5, &[(0, 0x90, 72, 100)]);
    assert!(live_levels(&mut eng, &s, 60, 100, -1, &[])[99] > 0.01, "the other key is still down");
}

#[test]
fn clip_notes_end_when_playback_runs_out_while_the_track_is_still_monitored() {
    let mut s = synth_session(-6.0);
    s.tracks[0].mixer.record_arm = true;
    let mut out = vec![vec![0.0f32; 512]; 2];
    // Playback stops by itself in the middle of the clip's note (no reset, as at a range end),
    // and the armed track goes on being rendered for live input.
    let stopped = |eng: &mut MixEngine, out: &mut Vec<Vec<f32>>, live: &[LiveMidi]| {
        eng.monitor_only = true;
        eng.midi.clear();
        eng.midi.extend_from_slice(live);
        eng.render(&s, 5_120, 512, out);
        eng.midi.clear();
        peak(&out[0])
    };
    let mut eng = MixEngine::new(48_000.0, 512);
    assert!(live_levels(&mut eng, &s, 0, 10, -1, &[])[9] > 0.01);
    let tail = (0..200).map(|_| stopped(&mut eng, &mut out, &[])).last().unwrap();
    assert!(tail < 1e-4, "the clip's note was left on: {tail}");
    // A key held on the same pitch at that moment stays, and ends with its own release.
    let mut eng = MixEngine::new(48_000.0, 512);
    live_levels(&mut eng, &s, 0, 10, 5, &[(0, 0x90, 60, 100)]);
    let held = (0..200).map(|_| stopped(&mut eng, &mut out, &[])).last().unwrap();
    assert!(held > 0.01, "{held}");
    stopped(&mut eng, &mut out, &[LiveMidi { offset: 0, port: 0, status: 0x80, data1: 60, data2: 0, echo: false }]);
    let released = (0..200).map(|_| stopped(&mut eng, &mut out, &[])).last().unwrap();
    assert!(released < 1e-4, "{released}");
}

#[test]
fn the_clips_sustain_pedal_goes_up_when_playback_runs_out_under_monitoring() {
    use soundcraft_midi::{CtrlEvent, CtrlKind};
    // The clip holds the pedal down from its start and never lifts it before playback ends.
    let mut s = synth_session(-6.0);
    s.tracks[0].mixer.record_arm = true;
    let ClipContent::Midi { sequence } = &mut s.tracks[0].playlist_mut().unwrap().clips[0].content else { panic!("a MIDI clip") };
    sequence.ctrls.push(CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(64), value: 127 });
    let mut out = vec![vec![0.0f32; 512]; 2];
    let stopped = |eng: &mut MixEngine, out: &mut Vec<Vec<f32>>, live: &[LiveMidi]| {
        eng.monitor_only = true;
        eng.midi.clear();
        eng.midi.extend_from_slice(live);
        eng.render(&s, 5_120, 512, out);
        eng.midi.clear();
        peak(&out[0])
    };
    // Playback stops by itself in the middle of the note (no reset): the note-off alone would
    // leave the instrument sustaining it for as long as the track is monitored.
    let mut eng = MixEngine::new(48_000.0, 512);
    assert!(live_levels(&mut eng, &s, 0, 10, -1, &[])[9] > 0.01);
    let tail = (0..200).map(|_| stopped(&mut eng, &mut out, &[])).last().unwrap();
    assert!(tail < 1e-4, "the clip's pedal kept its note on: {tail}");
    // A key held live on the same pitch stays, and ends with its own release.
    let mut eng = MixEngine::new(48_000.0, 512);
    live_levels(&mut eng, &s, 0, 10, 5, &[(0, 0x90, 60, 100)]);
    let held = (0..200).map(|_| stopped(&mut eng, &mut out, &[])).last().unwrap();
    assert!(held > 0.01, "{held}");
    stopped(&mut eng, &mut out, &[LiveMidi { offset: 0, port: 0, status: 0x80, data1: 60, data2: 0, echo: false }]);
    let released = (0..200).map(|_| stopped(&mut eng, &mut out, &[])).last().unwrap();
    assert!(released < 1e-4, "{released}");
}

#[test]
fn a_lost_ports_controllers_are_reset_and_the_other_ports_kept() {
    let (s, _, mut eng, heard) = ears_session();
    let ev = |port, status, data1, data2| LiveMidi { offset: 0, port, status, data1, data2, echo: false };
    // Port 0 bends the pitch; port 1 sets the volume.
    eng.midi.extend([ev(0, 0xE0, 0, 0x7F), ev(1, 0xB0, 7, 100)]);
    render_block(&mut eng, &s, 0);
    eng.midi.clear();
    heard.lock().unwrap().clear();
    // Port 0 is unplugged while the track goes on playing port 1: the bend must not stay. The
    // controllers are reset (to the clips' values: there are none) and port 1's volume is sent
    // again.
    eng.midi_lost = midi_port_bit(0);
    render_block(&mut eng, &s, 512);
    eng.midi_lost = 0;
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(0, [0xB0, 121, 0]), (0, [0xB0, 7, 100])]);
    // A port that set no controller changes nothing; neither does the same port again.
    eng.midi_lost = midi_port_bit(5) | midi_port_bit(0);
    render_block(&mut eng, &s, 1024);
    assert!(heard.lock().unwrap().is_empty());
}

/// A start that keeps what is played live ([`MixEngine::start_at`]) resets the instrument's
/// controllers to the clips' values, then sends the live ones again: a bend held while the
/// transport starts is not undone.
#[test]
fn a_start_that_keeps_live_input_sends_its_controllers_again() {
    let (s, _, mut eng, heard) = ears_session();
    let ev = |status, data1, data2| LiveMidi { offset: 0, port: 0, status, data1, data2, echo: false };
    // Stopped: a bend, then the mod wheel.
    eng.monitor_only = true;
    eng.midi.extend([ev(0xE0, 0, 0x7F), ev(0xB0, 1, 90)]);
    render_block(&mut eng, &s, 0);
    eng.midi.clear();
    heard.lock().unwrap().clear();
    // The transport starts at the same place.
    eng.monitor_only = false;
    eng.start_at(0);
    render_block(&mut eng, &s, 0);
    let resets = (0..16u8).map(|channel| (0, [0xB0 | channel, 121, 0]));
    let expected: Vec<_> = resets.chain([(0, [0xE0, 0, 0x7F]), (0, [0xB0, 1, 90])]).collect();
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), expected);
    // Only the first block of the pass sends them.
    render_block(&mut eng, &s, 512);
    assert!(heard.lock().unwrap().is_empty());
}

#[test]
fn a_clip_controller_at_the_start_of_the_block_a_port_is_lost_in_keeps_its_new_value() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Sequence};
    let (mut s, t, mut eng, heard) = ears_session();
    // The clip sets the mod wheel at its start and again 24 ticks in: sample 600 at 120 bpm.
    let mut seq = Sequence::default();
    seq.ctrls.push(CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(1), value: 10 });
    seq.ctrls.push(CtrlEvent { tick: 24, channel: 0, kind: CtrlKind::Cc(1), value: 90 });
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "c", 0, 24_000, seq));
    // A device bends the pitch in the block before the one that starts at sample 600.
    eng.midi.push(LiveMidi { offset: 0, port: 0, status: 0xE0, data1: 0, data2: 0x7F, echo: false });
    render_block(&mut eng, &s, 88);
    eng.midi.clear();
    heard.lock().unwrap().clear();
    // The device goes away. Its bend is taken back (a reset, then the clip's value as it stood
    // before this block), and only then come the clip's events of this block: the mod wheel
    // ends at the value the clip gives it here, not at the one from before.
    eng.midi_lost = midi_port_bit(0);
    render_block(&mut eng, &s, 600);
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(0, [0xB0, 121, 0]), (0, [0xB0, 1, 10]), (0, [0xB0, 1, 90])]);
}

#[test]
fn the_clips_sustain_pedal_is_not_put_down_again_when_a_device_goes_away_while_stopped() {
    use soundcraft_midi::{CtrlEvent, CtrlKind};
    // The clip holds the pedal down from its start; playback runs out in the middle of it.
    let mut s = synth_session(-6.0);
    s.tracks[0].mixer.record_arm = true;
    let ClipContent::Midi { sequence } = &mut s.tracks[0].playlist_mut().unwrap().clips[0].content else { panic!("a MIDI clip") };
    sequence.ctrls.push(CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(64), value: 127 });
    let mut out = vec![vec![0.0f32; 512]; 2];
    let mut eng = MixEngine::new(48_000.0, 512);
    live_levels(&mut eng, &s, 0, 10, -1, &[]);
    let mut stopped = |eng: &mut MixEngine, lost: u64, live: &[LiveMidi]| {
        eng.monitor_only = true;
        eng.midi_lost = lost;
        eng.midi.clear();
        eng.midi.extend_from_slice(live);
        eng.render(&s, 5_120, 512, &mut out);
        eng.midi.clear();
        eng.midi_lost = 0;
        peak(&out[0])
    };
    let ev = |port, status, data1, data2| LiveMidi { offset: 0, port, status, data1, data2, echo: false };
    // Stopped, two devices play: one bends the pitch and is then unplugged. The controllers are
    // set again from the clips, whose pedal is down at this position and will never come up.
    stopped(&mut eng, 0, &[ev(0, 0xE0, 0, 0x7F)]);
    stopped(&mut eng, midi_port_bit(0), &[]);
    // A key of the other device sounds while it is held, and ends with its release.
    stopped(&mut eng, 0, &[ev(1, 0x90, 64, 100)]);
    let held = (0..20).map(|_| stopped(&mut eng, 0, &[])).last().unwrap();
    assert!(held > 0.01, "the live note plays: {held}");
    stopped(&mut eng, 0, &[ev(1, 0x80, 64, 0)]);
    let tail = (0..200).map(|_| stopped(&mut eng, 0, &[])).last().unwrap();
    assert!(tail < 1e-4, "the clips' pedal held the live note: {tail}");
}

#[test]
fn a_volume_or_pan_left_by_a_device_that_went_away_goes_back_to_the_midi_default() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Sequence};
    let ev = |port, status, data1, data2| LiveMidi { offset: 0, port, status, data1, data2, echo: false };
    let lost = |eng: &mut MixEngine, s: &Session, pos: i64, bits: u64| {
        eng.midi.clear();
        eng.midi_lost = bits;
        render_block(eng, s, pos);
        eng.midi_lost = 0;
    };
    // Port 0 turns the volume down to nothing and the pan hard left, and is unplugged. The
    // reset of the controllers does not touch those two: they are set to MIDI's defaults.
    let (s, _, mut eng, heard) = ears_session();
    eng.midi.extend([ev(0, 0xB0, 7, 0), ev(0, 0xB0, 10, 0), ev(0, 0xB0, 1, 50)]);
    render_block(&mut eng, &s, 0);
    heard.lock().unwrap().clear();
    lost(&mut eng, &s, 512, midi_port_bit(0));
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(0, [0xB0, 121, 0]), (0, [0xB0, 7, 100]), (0, [0xB0, 10, 64])]);
    lost(&mut eng, &s, 1024, midi_port_bit(0));
    assert!(heard.lock().unwrap().is_empty(), "once");
    // A device that is still there has the say: its volume is sent again, no default.
    let (s, _, mut eng, heard) = ears_session();
    eng.midi.extend([ev(1, 0xB0, 7, 90), ev(0, 0xB0, 7, 0)]);
    render_block(&mut eng, &s, 0);
    heard.lock().unwrap().clear();
    lost(&mut eng, &s, 512, midi_port_bit(0));
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(0, [0xB0, 121, 0]), (0, [0xB0, 7, 90])]);
    // That device is the one whose volume the instrument has now: when it goes too, the default.
    lost(&mut eng, &s, 1024, midi_port_bit(1));
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(0, [0xB0, 121, 0]), (0, [0xB0, 7, 100])]);
    // So have the clips: their volume at this position, no default.
    let (mut s, t, mut eng, heard) = ears_session();
    let mut seq = Sequence::default();
    seq.ctrls.push(CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(7), value: 80 });
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "c", 0, 24_000, seq));
    render_block(&mut eng, &s, 0);
    eng.midi.push(ev(0, 0xB0, 7, 0));
    render_block(&mut eng, &s, 512);
    heard.lock().unwrap().clear();
    lost(&mut eng, &s, 1024, midi_port_bit(0));
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(0, [0xB0, 121, 0]), (0, [0xB0, 7, 80])]);
    // The track leaves record with the volume down: the next block's reset is followed by the
    // default as well.
    let (mut s, t, mut eng, heard) = ears_session();
    eng.midi.push(ev(0, 0xB0, 7, 0));
    render_block(&mut eng, &s, 0);
    eng.midi.clear();
    s.track_mut(t).unwrap().mixer.record_arm = false;
    render_block(&mut eng, &s, 512);
    heard.lock().unwrap().clear();
    render_block(&mut eng, &s, 1024);
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(0, [0xB0, 121, 0]), (0, [0xB0, 7, 100])]);
}

#[test]
fn a_volume_the_full_controller_table_forgot_is_reset_only_when_its_own_device_goes() {
    let ev = |port, status, data1, data2| LiveMidi { offset: 0, port, status, data1, data2, echo: false };
    let (s, _, mut eng, heard) = ears_session();
    // Keys (port 0) sets the volume. A third device then sets so many controllers that the
    // table forgets that value, and Pad (port 1) bends the pitch.
    eng.midi.push(ev(0, 0xB0, 7, 30));
    render_block(&mut eng, &s, 0);
    eng.midi.clear();
    eng.midi.extend((0..crate::live_midi::MAX_LIVE_CTRLS as u8).map(|n| ev(2, 0xB0, 20 + n, 1)));
    eng.midi.push(ev(1, 0xE0, 0, 0x7F));
    render_block(&mut eng, &s, 512);
    let lost = |eng: &mut MixEngine, pos: i64, port: u8| {
        heard.lock().unwrap().clear();
        eng.midi.clear();
        eng.midi_lost = midi_port_bit(port);
        render_block(eng, &s, pos);
        eng.midi_lost = 0;
        heard.lock().unwrap().iter().filter(|(_, m)| m[1] == 7 || m[1] == 121).map(|(_, m)| *m).collect::<Vec<_>>()
    };
    // Pad goes: the controllers are reset for its bend, but the volume is Keys', who is still
    // there, and is left alone.
    assert_eq!(lost(&mut eng, 1024, 1), [[0xB0, 121, 0]]);
    // Keys goes: now the volume goes back to the default.
    assert_eq!(lost(&mut eng, 1536, 0), [[0xB0, 121, 0], [0xB0, 7, 100]]);
    // Two devices set the volume one after the other, and the table forgets both values. The
    // instrument has the later one: when the earlier setter goes, it stays.
    eng.midi.extend([ev(0, 0xB0, 7, 20), ev(3, 0xB0, 7, 30), ev(0, 0xE0, 0, 0x7F)]);
    eng.midi.extend((0..crate::live_midi::MAX_LIVE_CTRLS as u8).map(|n| ev(2, 0xB0, 20 + n, 2)));
    render_block(&mut eng, &s, 2048);
    assert_eq!(lost(&mut eng, 2560, 0), [[0xB0, 121, 0]], "the later setter is still there");
    assert_eq!(lost(&mut eng, 3072, 3), [[0xB0, 121, 0], [0xB0, 7, 100]]);
}

#[test]
fn a_clip_volume_moved_earlier_by_the_track_delay_counts_as_set_when_a_device_goes_away() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Sequence};
    let ev = |port, status, data1, data2| LiveMidi { offset: 0, port, status, data1, data2, echo: false };
    // The clip sets the volume at tick 960; the track's MIDI delay of -960 ticks plays it at 0.
    let (mut s, t, mut eng, heard) = ears_session();
    let mut seq = Sequence::default();
    seq.ctrls.push(CtrlEvent { tick: 960, channel: 0, kind: CtrlKind::Cc(7), value: 80 });
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "c", 0, 48_000, seq));
    s.edit.values.insert(format!("rtp.{}.delay", t.0), -960.0);
    render_block(&mut eng, &s, 0);
    // A device turns the volume down and is unplugged, long before tick 960.
    eng.midi.push(ev(0, 0xB0, 7, 0));
    render_block(&mut eng, &s, 512);
    heard.lock().unwrap().clear();
    eng.midi.clear();
    eng.midi_lost = midi_port_bit(0);
    render_block(&mut eng, &s, 1024);
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(0, [0xB0, 121, 0]), (0, [0xB0, 7, 80])], "the clip's volume, not the default");
}

#[test]
fn soloing_a_nested_folder_keeps_descendants_and_a_solo_safe_return_audible() {
    let (mut s, child) = session_with_dc(0.5, 4800);
    add_dc_track(&mut s, 0.5, 4800);
    let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Outer"));
    let inner = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Inner"));
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let return_track = s.track_mut(aux).unwrap();
    return_track.mixer.input = Route::Bus(bus);
    let outer_track = s.track_mut(outer).unwrap();
    outer_track.mixer.solo = true;
    let inner_track = s.track_mut(inner).unwrap();
    inner_track.folder = Some(outer);
    s.track_mut(child).unwrap().folder = Some(inner);
    let child_track = s.track_mut(child).unwrap();
    child_track.mixer.output = Route::None;
    let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
    send.level_db = 0.0;
    child_track.mixer.sends[0] = Some(send);

    assert_eq!(shaded(&s), [false, true, false, false, false], "child, other, outer, inner, return");
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert!(out[0][2000].abs() > 0.1, "folder descendants and their return should sound");

    s.track_mut(child).unwrap().mixer.mute = true;
    let muted = render_range(&s, Range::new(0, 4800), 512);
    assert!(muted[0][2000].abs() < 1e-6, "manual child mute must remain effective");

    // With nothing soloed feeding it, the return is heard only as a Solo Safe one.
    s.track_mut(child).unwrap().mixer.sends[0] = None;
    assert!(solo_mutes(&s, s.track(aux).unwrap()));
    s.track_mut(aux).unwrap().mixer.solo_safe = true;
    assert!(!solo_mutes(&s, s.track(aux).unwrap()));
}

#[test]
fn soloing_a_folder_does_not_make_it_solo_safe() {
    let (mut s, child) = session_with_dc(0.5, 4800);
    let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Folder"));
    s.track_mut(child).unwrap().folder = Some(folder);
    let t = s.track_mut(folder).unwrap();
    t.mixer.solo = true;
    assert!(!t.mixer.solo_safe);
    assert!(!solo_mutes(&s, s.track(child).unwrap()));

    // With its own solo off, another track's solo mutes the folder like any other track.
    let other = add_dc_track(&mut s, 0.5, 4800);
    s.track_mut(folder).unwrap().mixer.solo = false;
    s.track_mut(other).unwrap().mixer.solo = true;
    assert!(solo_mutes(&s, s.track(folder).unwrap()));
}

#[test]
fn an_inactive_solo_does_not_activate_solo_routing() {
    let (mut s, child) = session_with_dc(0.5, 4800);
    let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Folder"));
    s.track_mut(child).unwrap().folder = Some(folder);
    let folder_track = s.track_mut(folder).unwrap();
    folder_track.inactive = true;
    folder_track.mixer.solo = true;

    assert!(!crate::routing::any_solo(&s));
    assert!(!solo_mutes(&s, s.track(child).unwrap()));

    // With the solo on through another track, the inactive folder keeps nothing in it audible.
    let other = add_dc_track(&mut s, 0.5, 4800);
    s.track_mut(other).unwrap().mixer.solo = true;
    assert!(solo_mutes(&s, s.track(child).unwrap()));
}

#[test]
fn soloing_a_deep_folder_keeps_its_descendant_audible() {
    let (mut s, child) = session_with_dc(0.5, 4800);
    let mut parent = None;
    let mut outer = None;
    for depth in 0..65 {
        let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        s.track_mut(folder).unwrap().folder = parent;
        parent = Some(folder);
        if depth == 0 {
            outer = Some(folder);
        }
    }
    s.track_mut(child).unwrap().folder = parent;
    s.track_mut(outer.unwrap()).unwrap().mixer.solo = true;

    assert!(!solo_mutes(&s, s.track(child).unwrap()));
}

#[test]
fn soloing_the_vca_of_a_folder_keeps_the_tracks_in_it_audible() {
    let (mut s, child) = session_with_dc(0.5, 4800);
    // Muted, so that only the folder's track can make the sound the render is checked for.
    let other = add_dc_track(&mut s, 0.5, 4800);
    s.track_mut(other).unwrap().mixer.mute = true;
    let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Folder"));
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, Some("VCA"));
    s.track_mut(child).unwrap().folder = Some(folder);
    s.track_mut(folder).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(vca).unwrap().mixer.solo = true;

    assert_eq!(shaded(&s), [false, true, false, false], "child, other, folder, VCA");
    let out = render_range(&s, Range::new(0, 4800), 512);
    assert!(out[0][2000].abs() > 0.1, "the folder's track should sound");

    // With the folder's track muted, nothing else sounds: the sound above is its own.
    s.track_mut(child).unwrap().mixer.mute = true;
    let muted = render_range(&s, Range::new(0, 4800), 512);
    assert!(muted[0][2000].abs() < 1e-6, "only the folder's track sounds");
}

/// A send taken off and put back while the song plays starts with what plays now.
#[test]
fn a_send_put_back_plays_nothing_from_before_it_was_removed() {
    let (mut s, t) = session_with_dc(0.5, 512);
    s.edit.delay_compensation = true;
    s.outputs.push(soundcraft_model::OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Mono });
    let bus = s.add_bus("Verb", ChannelFormat::Mono);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
    let aux = s.track_mut(aux).unwrap();
    aux.mixer.input = Route::Bus(bus);
    aux.mixer.output = Route::Hardware("Phones".into());
    let mut late = Insert::new("compressor");
    late.params.insert("lookahead".into(), 5.0);
    aux.mixer.inserts[0] = Some(late);
    let mut send = soundcraft_model::SendSlot::new(Route::Hardware("Phones".into()));
    send.level_db = 0.0;
    s.track_mut(t).unwrap().mixer.sends[0] = Some(send.clone());
    let mut mix = MixEngine::new(48_000.0, 128);
    mix.set_hardware_channels(4);
    let mut main = vec![vec![0.0f32; 128]; 2];
    let mut loudest = |s: &Session, blocks: std::ops::Range<i64>| {
        blocks.fold(0.0f32, |peak, block| {
            mix.render(s, block * 128, 128, &mut main);
            mix.hardware_output()[2].iter().fold(peak, |peak, x| peak.max(x.abs()))
        })
    };
    assert!(loudest(&s, 0..4) > 0.1);
    s.track_mut(t).unwrap().mixer.sends[0] = None;
    loudest(&s, 4..24);
    s.track_mut(t).unwrap().mixer.sends[0] = Some(send);
    assert_eq!(loudest(&s, 24..28), 0.0, "the song is silent here");
}

/// Sends go to output paths as well as busses: a send to a named output path sums into that
/// path's hardware channels
/// in the path's width (a mono send to a stereo path is panned; a mono path is fed as a mono bus
/// is), and a send to the main path joins the main mix.
#[test]
fn a_send_to_an_output_path_sums_into_its_hardware_channels() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    s.outputs.push(soundcraft_model::OutputPath { name: "Out 9-10".into(), first_channel: 8, format: ChannelFormat::Stereo });
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 4, format: ChannelFormat::Mono });
    {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.output = Route::None;
        let mut pair = soundcraft_model::SendSlot::new(Route::Hardware("out 9-10".into()));
        pair.level_db = 0.0;
        tr.mixer.sends[0] = Some(pair);
        let mut cue = soundcraft_model::SendSlot::new(Route::Hardware("Cue".into()));
        cue.level_db = -6.0;
        tr.mixer.sends[1] = Some(cue);
    }
    let render = |s: &Session| {
        let mut mix = MixEngine::new(48_000.0, 512);
        mix.set_hardware_channels(12);
        let mut out = vec![vec![0.0f32; 512]; 2];
        for pos in (0..2048).step_by(512) {
            mix.clear_hardware_output(512);
            mix.render(s, pos as i64, 512, &mut out);
        }
        (out, mix.hardware_output().iter().map(|channel| channel[100]).collect::<Vec<f32>>())
    };
    let (main, hw) = render(&s);
    let centre = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    assert!((hw[8] - centre).abs() < 1e-3 && (hw[9] - centre).abs() < 1e-3, "a centred mono send on Out 9-10: {hw:?}");
    assert!((hw[4] - 0.5 * db_to_gain(-6.0)).abs() < 1e-3, "the mono path takes the send as a mono bus does: {hw:?}");
    for (channel, sample) in hw.iter().enumerate().filter(|(channel, _)| ![4, 8, 9].contains(channel)) {
        assert!(sample.abs() < 1e-6, "channel {channel} stays silent: {hw:?}");
    }
    assert!(main[0][100].abs() < 1e-6, "the track's output is off, so the main mix is silent");

    // The send's pan places a mono track on the pair, as on a stereo bus.
    if let Some(Some(send)) = s.track_mut(t).unwrap().mixer.sends.get_mut(0) {
        send.pan = -1.0;
    }
    let (_, hw) = render(&s);
    assert!(hw[8] > 0.49 && hw[9].abs() < 1e-4, "hard left: {hw:?}");

    // Muted, the send plays nothing; to the main path, it joins the main mix.
    if let Some(Some(send)) = s.track_mut(t).unwrap().mixer.sends.get_mut(1) {
        send.mute = true;
    }
    if let Some(Some(send)) = s.track_mut(t).unwrap().mixer.sends.get_mut(0) {
        send.target = Route::Main;
    }
    let (main, hw) = render(&s);
    assert!(hw.iter().all(|sample| sample.abs() < 1e-6), "{hw:?}");
    assert!(main[0][100] > 0.49 && main[1][100].abs() < 1e-4, "the send to the main path plays on the main mix");

    // A send to a path that does not fit the device is silent, as a track output there is.
    if let Some(Some(send)) = s.track_mut(t).unwrap().mixer.sends.get_mut(0) {
        send.target = Route::Hardware("Out 9-10".into());
    }
    let mut mix = MixEngine::new(48_000.0, 512);
    mix.set_hardware_channels(8);
    let mut out = vec![vec![0.0f32; 512]; 2];
    mix.render(&s, 0, 512, &mut out);
    assert!(mix.hardware_output().iter().all(|channel| channel[100].abs() < 1e-6));
}

/// A bounce of the main mix (File › Bounce Mix, `soundcraft-cli run --bounce`) takes the main path
/// as its source: only what is routed to the main path is in it. What is routed to another output
/// path is left out, even a path that shares the main path's channels.
#[test]
fn a_main_mix_bounce_leaves_out_what_is_routed_to_other_output_paths() {
    let (mut s, t) = session_with_dc(0.5, 4800);
    if s.outputs.is_empty() {
        s.outputs.push(soundcraft_model::OutputPath { name: "Out 1-2".into(), first_channel: 0, format: ChannelFormat::Stereo });
    }
    let main_name = s.outputs[0].name.clone();
    s.outputs.push(soundcraft_model::OutputPath { name: "Speakers".into(), first_channel: 0, format: ChannelFormat::Stereo });
    s.outputs.push(soundcraft_model::OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
    let peak = |s: &Session| render_range(s, Range::new(0, 4800), 512).iter().flat_map(|c| c.iter()).fold(0.0f32, |m, x| m.max(x.abs()));
    for main in [Route::Main, Route::Hardware(main_name)] {
        s.track_mut(t).unwrap().mixer.output = main.clone();
        assert!(peak(&s) > 0.3, "a track on the main path ({main:?}) is in the bounce");
    }
    for other in ["Speakers", "Phones"] {
        s.track_mut(t).unwrap().mixer.output = Route::Hardware(other.into());
        assert!(peak(&s) < 1e-6, "a track on {other} is not in the main mix bounce");
        let tr = s.track_mut(t).unwrap();
        tr.mixer.output = Route::None;
        let mut send = soundcraft_model::SendSlot::new(Route::Hardware(other.into()));
        send.level_db = 0.0;
        tr.mixer.sends[0] = Some(send);
        assert!(peak(&s) < 1e-6, "a send to {other} is not in the main mix bounce");
        s.track_mut(t).unwrap().mixer.sends[0] = None;
    }
}

/// Low latency monitoring during recording (#1754): a track that is record-enabled,
/// TrackInput-enabled or punched in has its delay compensation suspended automatically, with no
/// option, so a latent plugin on *another* track does not delay what the performer hears.
/// Options › Low Latency Monitoring is the hardware-mixer feature and changes nothing here.
/// Without delay compensation nothing waits anyway.
#[test]
fn a_monitored_input_is_kept_out_of_delay_compensation_without_any_option() {
    let monitored_delay = |low_latency: bool| {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        s.edit.set_flag("options.low_latency_monitoring", low_latency);
        let latent = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(latent).unwrap().mixer.inserts[0] = Some(Insert::new("maximizer"));
        let mon = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let t = s.track_mut(mon).unwrap();
        t.mixer.input = Route::Hardware("In 1".into());
        t.mixer.input_monitor = true;
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut found = None;
        for b in 0..8 {
            let mut input = vec![0.0f32; 512];
            if b == 2 {
                input[100] = 0.5;
            }
            eng.input = vec![input];
            eng.monitor_only = true;
            let mut out = vec![vec![0.0f32; 512]; 2];
            eng.render(&s, b * 512, 512, &mut out);
            if found.is_none()
                && let Some(i) = out[0].iter().position(|x| x.abs() > 0.05)
            {
                found = Some(b as usize * 512 + i);
            }
        }
        (found.expect("the impulse comes through") as i64 - (2 * 512 + 100), eng.latency)
    };
    let (waits, latency) = monitored_delay(false);
    assert!(latency > 0, "the Maximizer adds latency to compensate");
    assert_eq!(waits, 0, "the monitored input does not wait for the latent track");
    assert_eq!(monitored_delay(true).0, 0, "Low Latency Monitoring changes nothing here");
}

/// A singer hears their input without waiting in a headphone mix as well: on a path that a latent
/// aux returns to, and on one that shares the main mix's channels, as a track output and as a send.
#[test]
fn a_monitored_input_does_not_wait_on_an_output_path() {
    for first in [2u16, 0] {
        for send in [false, true] {
            let mut s = Session::default();
            s.edit.delay_compensation = true;
            s.outputs.push(soundcraft_model::OutputPath { name: "Phones".into(), first_channel: first, format: ChannelFormat::Mono });
            let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
            s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
            s.track_mut(aux).unwrap().mixer.output = Route::Hardware("Phones".into());
            s.track_mut(aux).unwrap().mixer.inserts[0] = Some(lookahead());
            let mon = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let m = &mut s.track_mut(mon).unwrap().mixer;
            m.input = Route::Hardware("In 1".into());
            m.input_monitor = true;
            m.output = if send { Route::None } else { Route::Hardware("Phones".into()) };
            if send {
                let mut slot = soundcraft_model::SendSlot::new(Route::Hardware("Phones".into()));
                slot.level_db = 0.0;
                m.sends[0] = Some(slot);
            }
            let mut eng = MixEngine::new(48_000.0, 512);
            eng.set_hardware_channels(4);
            let mut heard = Vec::new();
            for b in 0..6 {
                let mut input = vec![0.0f32; 512];
                if b == 2 {
                    input[100] = 0.5;
                }
                eng.input = vec![input];
                eng.monitor_only = true;
                eng.clear_hardware_output(512);
                eng.render(&s, b * 512, 512, &mut [vec![0.0f32; 512], vec![0.0f32; 512]]);
                heard.extend_from_slice(&eng.hardware_output()[usize::from(first)][..512]);
            }
            assert!(eng.latency > 0);
            assert_eq!(impulse_at(&heard), vec![2 * 512 + 100], "channel {first}, send: {send}");
        }
    }
}

/// As above when the punch-out falls inside a block: on a named output path, by the track's output
/// or a send, the input plays up to that sample without a wait, and none of it plays again after.
#[test]
fn an_input_up_to_a_punch_out_inside_a_block_does_not_wait_on_an_output_path() {
    for first in [2u16, 0] {
        for send in [false, true] {
            let mut s = Session::default();
            s.edit.delay_compensation = true;
            s.edit.click = false;
            s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
            s.outputs.push(soundcraft_model::OutputPath { name: "Phones".into(), first_channel: first, format: ChannelFormat::Mono });
            let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
            s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
            s.track_mut(aux).unwrap().mixer.output = Route::Hardware("Phones".into());
            s.track_mut(aux).unwrap().mixer.inserts[0] = Some(lookahead());
            let armed = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let m = &mut s.track_mut(armed).unwrap().mixer;
            m.input = Route::Hardware("In 1".into());
            m.record_arm = true;
            m.output = if send { Route::None } else { Route::Hardware("Phones".into()) };
            if send {
                let mut slot = soundcraft_model::SendSlot::new(Route::Hardware("Phones".into()));
                slot.level_db = 0.0;
                m.sends[0] = Some(slot);
            }
            let mut eng = MixEngine::new(48_000.0, 512);
            eng.set_hardware_channels(4);
            eng.recording = true;
            let out_at = 4 * 512 + 128;
            eng.punch = Some(Range::new(0, out_at as i64));
            let mut heard = Vec::new();
            for b in 0..8 {
                eng.input = vec![vec![0.5; 512]];
                eng.clear_hardware_output(512);
                eng.render(&s, b * 512, 512, &mut [vec![0.0f32; 512], vec![0.0f32; 512]]);
                heard.extend_from_slice(&eng.hardware_output()[usize::from(first)][..512]);
            }
            let level = heard[out_at - 129];
            assert!(level > 0.05, "channel {first}, send: {send}: the input is heard inside the punch");
            let wrong = |(i, x): (usize, &f32)| (x - if i < out_at { level } else { 0.0 }).abs() > 1e-6;
            let at = heard.iter().enumerate().skip(4 * 512).position(wrong);
            assert_eq!(at, None, "channel {first}, send: {send}: samples from the block of the punch-out");
        }
    }
}

/// A mono track hearing "In 1" (monitored, or armed and punched in over `punch` while recording)
/// routed to `output`, on an engine with 4 device channels and delay compensation on.
fn adv_listening_track(s: &mut Session, output: Route, punch: Option<Range>) -> (TrackId, MixEngine) {
    s.edit.click = false;
    s.edit.delay_compensation = true;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let m = &mut s.track_mut(t).unwrap().mixer;
    m.input = Route::Hardware("In 1".into());
    m.output = output;
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_hardware_channels(4);
    match punch {
        None => s.track_mut(t).unwrap().mixer.input_monitor = true,
        Some(range) => {
            s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
            s.track_mut(t).unwrap().mixer.record_arm = true;
            eng.recording = true;
            eng.punch = Some(range);
        }
    }
    (t, eng)
}

/// Renders 4096 frames of `s`, the input carrying an impulse of 0.25 at each of `impulses`: the
/// main mix's first channel, then each physical channel.
fn adv_render(s: &Session, eng: &mut MixEngine, impulses: &[usize]) -> (Vec<f32>, Vec<Vec<f32>>) {
    let mut out = vec![vec![0.0f32; 512]; 2];
    let (mut main, mut physical) = (Vec::new(), vec![Vec::new(); 4]);
    for pos in (0..4096).step_by(512) {
        let mut input = vec![0.0f32; 512];
        for &at in impulses.iter().filter(|&&at| (pos..pos + 512).contains(&at)) {
            input[at - pos] = 0.25;
        }
        eng.input = vec![input];
        eng.clear_hardware_output(512);
        eng.render(s, pos as i64, 512, &mut out);
        main.extend_from_slice(&out[0][..512]);
        for (dst, src) in physical.iter_mut().zip(eng.hardware_output()) {
            dst.extend_from_slice(&src[..512]);
        }
    }
    (main, physical)
}

/// Punched in and out inside blocks (2 and 4), with impulses in the input frames of both split
/// blocks and of the whole block between them; or monitored, with one impulse.
const ADV_PUNCH: Range = Range { start: 1024 + 50, end: 2048 + 300 };
fn adv_cases() -> [(Option<Range>, &'static [usize]); 2] {
    [(None, &[1100]), (Some(ADV_PUNCH), &[1100, 1600, 2100])]
}

/// A monitored input routed to a cue path and sent through an aux with a look-ahead that returns
/// there: the dry signal is heard at once and the return comes later by the aux's latency, like
/// extra pre-delay on the effect (a known limit: the input does not wait for an aux it feeds). The
/// same on the main mix. Also for an input punched in and out inside blocks: each copy once,
/// nothing else, nothing after the punch-out.
#[test]
fn adv_monitored_input_dry_and_aux_return_on_cue_line_up() {
    // The cue on its own channels, and the main mix the same way.
    for to in [Route::Hardware("Cue".into()), Route::Main] {
        for (punch, impulses) in adv_cases() {
            for by_send in [false, true] {
                let mut s = Session::default();
                s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 2, format: ChannelFormat::Mono });
                let bus = s.add_bus("Verb Bus", ChannelFormat::Mono);
                let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Verb"));
                let a = &mut s.track_mut(aux).unwrap().mixer;
                a.input = Route::Bus(bus);
                a.output = to.clone();
                a.inserts[0] = Some(lookahead());
                let output = if by_send { Route::None } else { to.clone() };
                let (t, mut eng) = adv_listening_track(&mut s, output, punch);
                let m = &mut s.track_mut(t).unwrap().mixer;
                for (slot, target) in [(0, Some(Route::Bus(bus))), (1, by_send.then(|| to.clone()))] {
                    m.sends[slot] = target.map(|target| soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(target) });
                }
                let (main, physical) = adv_render(&s, &mut eng, impulses);
                let heard = if to == Route::Main { &main } else { &physical[2] };
                let mut want: Vec<usize> = impulses.iter().flat_map(|&at| [at, at + 240]).collect();
                want.sort_unstable();
                let case = format!("{to:?}, punch {punch:?}, send: {by_send}");
                assert_eq!(impulse_at(heard), want, "{case}: the dry input at once, the aux return 240 later");
                for &at in impulses {
                    assert!(heard[at].abs() > 0.1, "{case}: the dry input at {at}: {}", heard[at]);
                }
            }
        }
    }
}

/// A monitored input on the main mix and sent to a mono cue that shares the main mix's first
/// channel, with a look-ahead on the master fader: both copies reach that channel on the same
/// frame, so it is heard once. Also for a punch inside blocks.
#[test]
fn adv_monitored_input_on_main_and_overlapping_cue_heard_once() {
    for (punch, impulses) in adv_cases() {
        let mut s = Session::default();
        s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
        let (t, mut eng) = adv_listening_track(&mut s, Route::Main, punch);
        let send = soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Hardware("Cue".into())) };
        s.track_mut(t).unwrap().mixer.sends[0] = Some(send);
        let (main, physical) = adv_render(&s, &mut eng, impulses);
        let want: Vec<usize> = impulses.iter().map(|at| at + 240).collect();
        assert_eq!(impulse_at(&main), want, "punch {punch:?}: the master look-ahead delays the main mix");
        assert_eq!(impulse_at(&physical[0]), want, "punch {punch:?}: the cue on channel 0 lines up with the main mix");
    }
}

/// A monitored track routed to a subgroup (a bus to an aux without latency, onto the main mix) and
/// sent to a mono cue on the main mix's first channel, with a look-ahead on the master fader: its
/// copy on the main mix goes through the master inserts, so the cue's waits for them too and the
/// input is heard once on that channel. Also for a punch inside blocks.
#[test]
fn zz_adv_subgroup_on_main_and_overlapping_cue_heard_once() {
    for (punch, impulses) in adv_cases() {
        let mut s = Session::default();
        s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
        let bus = s.add_bus("Vox Bus", ChannelFormat::Mono);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Vox"));
        let a = &mut s.track_mut(aux).unwrap().mixer;
        (a.input, a.output) = (Route::Bus(bus), Route::Main);
        let (t, mut eng) = adv_listening_track(&mut s, Route::Bus(bus), punch);
        let send = soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Hardware("Cue".into())) };
        s.track_mut(t).unwrap().mixer.sends[0] = Some(send);
        let (main, physical) = adv_render(&s, &mut eng, impulses);
        let want: Vec<usize> = impulses.iter().map(|at| at + 240).collect();
        assert_eq!(impulse_at(&main), want, "punch {punch:?}: the master look-ahead delays the subgroup on the main mix");
        assert_eq!(impulse_at(&physical[0]), want, "punch {punch:?}: the cue on channel 0 lines up with the main mix");
    }
}

/// Only a track that may hear its input, and the auxes on its way, get a time on the main mix. The search runs in
/// every block, so the other tracks of a large session must not take part in it.
#[test]
fn only_monitored_tracks_and_auxes_get_a_time_on_the_main_mix() {
    let mut s = Session::default();
    let bus = s.add_bus("Vox Bus", ChannelFormat::Mono);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let pairs = [Route::Main, Route::Bus(bus)].map(|output| {
        [true, false].map(|monitored| {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let mixer = &mut s.track_mut(t).unwrap().mixer;
            (mixer.output, mixer.input_monitor) = (output.clone(), monitored);
            t
        })
    });
    let mut mix = MixEngine::new(48_000.0, 64);
    mix.sync(&s);
    mix.find_on_main(&s);
    let time = |id| mix.on_main[s.tracks.iter().position(|t| t.id == id).unwrap()];
    assert_eq!(time(aux), Some(0));
    for [monitored, plain] in pairs {
        assert_eq!((time(monitored), time(plain)), (Some(0), None));
    }
}

/// A monitored track that only sends to a cue on the main mix's first channel, its send to the
/// main mix muted (or at the silent floor): nothing of it is on the main mix, so the cue does not
/// wait for the master inserts.
#[test]
fn zz_adv_muted_main_send_cue_waits_anyway() {
    for silenced in ["mute", "floor"] {
        for (punch, impulses) in adv_cases() {
            let mut s = Session::default();
            s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
            let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
            s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
            let (t, mut eng) = adv_listening_track(&mut s, Route::None, punch);
            let m = &mut s.track_mut(t).unwrap().mixer;
            m.sends[0] = Some(soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Hardware("Cue".into())) });
            let mut main_send = soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Main) };
            match silenced {
                "mute" => main_send.mute = true,
                _ => main_send.level_db = f32::NEG_INFINITY,
            }
            m.sends[1] = Some(main_send);
            let (main, physical) = adv_render(&s, &mut eng, impulses);
            assert_eq!(impulse_at(&main), Vec::<usize>::new(), "{silenced}, punch {punch:?}: the main mix is silent");
            assert_eq!(impulse_at(&physical[0]), impulses.to_vec(), "{silenced}, punch {punch:?}: the cue plays the input at once");
        }
    }
}

/// A monitored track on the main mix with a send to a cue on its first channel and a send to an
/// effects aux (with a look-ahead) that returns to the main mix, with and without a look-ahead on
/// the master fader: the dry input reaches the cue where it reaches the main mix, once. The
/// effects return is a different signal, 240 later, and is not on the cue; it does not make the dry
/// cue wait for it.
#[test]
fn zz_adv_monitored_input_with_an_effects_send_is_heard_once_on_the_cue() {
    for master_la in [false, true] {
        for (punch, impulses) in adv_cases() {
            let mut s = Session::default();
            s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
            if master_la {
                let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
                s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
            }
            let bus = s.add_bus("Verb Bus", ChannelFormat::Mono);
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Verb"));
            let a = &mut s.track_mut(aux).unwrap().mixer;
            (a.input, a.output) = (Route::Bus(bus), Route::Main);
            a.inserts[0] = Some(lookahead());
            let (t, mut eng) = adv_listening_track(&mut s, Route::Main, punch);
            let open = |to: Route| soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(to) };
            let m = &mut s.track_mut(t).unwrap().mixer;
            m.sends[0] = Some(open(Route::Hardware("Cue".into())));
            m.sends[1] = Some(open(Route::Bus(bus)));
            let (main, physical) = adv_render(&s, &mut eng, impulses);
            let la = if master_la { 240 } else { 0 };
            let case = format!("master {master_la}, punch {punch:?}");
            let dry: Vec<usize> = impulses.iter().map(|at| at + la).collect();
            let mut both: Vec<usize> = impulses.iter().flat_map(|at| [at + la, at + la + 240]).collect();
            both.sort_unstable();
            assert_eq!(impulse_at(&main), both, "{case}: the main mix has the dry input, then the effects return");
            assert_eq!(impulse_at(&physical[0]), dry, "{case}: the cue has the dry input once, with the main mix's");
        }
    }
}

/// A monitored input sent to a cue on the main mix's first channel and, by a bus, to a subgroup
/// that is muted, with a look-ahead on the master fader: nothing of it reaches the main mix, so
/// the cue plays it at once.
#[test]
fn zz_adv_muted_subgroup_does_not_make_the_cue_wait() {
    for (punch, impulses) in adv_cases() {
        let mut s = Session::default();
        s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
        let bus = s.add_bus("Vox Bus", ChannelFormat::Mono);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Vox"));
        let a = &mut s.track_mut(aux).unwrap().mixer;
        (a.input, a.output, a.mute) = (Route::Bus(bus), Route::Main, true);
        a.inserts[0] = Some(lookahead());
        let (t, mut eng) = adv_listening_track(&mut s, Route::None, punch);
        let open = |to: Route| soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(to) };
        let m = &mut s.track_mut(t).unwrap().mixer;
        m.sends[0] = Some(open(Route::Hardware("Cue".into())));
        m.sends[1] = Some(open(Route::Bus(bus)));
        let (main, physical) = adv_render(&s, &mut eng, impulses);
        assert_eq!(impulse_at(&main), Vec::<usize>::new(), "punch {punch:?}: the muted subgroup is silent");
        assert_eq!(impulse_at(&physical[0]), impulses.to_vec(), "punch {punch:?}: the cue plays the input at once");
    }
}

/// A monitored track on the main mix (channels 0-1) and sent to a mono cue on channel 3, which
/// shares channels only with a four-channel path on 0-3, with a look-ahead on the master fader.
/// While the track does not play on the four-channel path no copy from the main mix reaches the
/// cue, which plays at once; when it also sends there, the cue lines up with the main mix.
#[test]
fn zz_adv_cue_linked_to_the_main_mix_only_by_an_unplayed_path_does_not_wait() {
    for plays_wide in [false, true] {
        for (punch, impulses) in adv_cases() {
            let mut s = Session::default();
            s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 3, format: ChannelFormat::Mono });
            s.outputs.push(soundcraft_model::OutputPath { name: "Wide".into(), first_channel: 0, format: ChannelFormat::Quad });
            let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
            s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
            let (t, mut eng) = adv_listening_track(&mut s, Route::Main, punch);
            let open = |to: Route| soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(to) };
            let m = &mut s.track_mut(t).unwrap().mixer;
            m.sends[0] = Some(open(Route::Hardware("Cue".into())));
            m.sends[1] = plays_wide.then(|| open(Route::Hardware("Wide".into())));
            let (main, physical) = adv_render(&s, &mut eng, impulses);
            let later: Vec<usize> = impulses.iter().map(|at| at + 240).collect();
            let case = format!("plays on the wide path: {plays_wide}, punch {punch:?}");
            assert_eq!(impulse_at(&main), later, "{case}: the main mix waits for the master look-ahead");
            let want = if plays_wide { later } else { impulses.to_vec() };
            assert_eq!(impulse_at(&physical[3]), want, "{case}: the cue on channel 3");
        }
    }
}

/// A monitored track whose output is the main mix's path by its name (as a session saved by an
/// older build can hold it), with a send to a cue on the first channel, a look-ahead on the master
/// fader and one on an aux: it is heard as with `Route::Main`, the main mix and the cue together.
#[test]
fn zz_adv_output_to_the_main_path_by_name_is_heard_as_the_main_mix() {
    for (punch, impulses) in adv_cases() {
        let mut heard = Vec::new();
        for by_name in [false, true] {
            let mut s = Session::default();
            s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
            let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
            s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
            let bus = s.add_bus("Fx Bus", ChannelFormat::Mono);
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Fx"));
            let a = &mut s.track_mut(aux).unwrap().mixer;
            (a.input, a.output) = (Route::Bus(bus), Route::Main);
            a.inserts[0] = Some(lookahead());
            let output = if by_name { Route::Hardware(s.outputs[0].name.clone()) } else { Route::Main };
            let (t, mut eng) = adv_listening_track(&mut s, output, punch);
            let send = soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Hardware("Cue".into())) };
            s.track_mut(t).unwrap().mixer.sends[0] = Some(send);
            heard.push(adv_render(&s, &mut eng, impulses));
        }
        assert_eq!(heard[0], heard[1], "punch {punch:?}: the path by name plays as the main mix");
    }
}

/// A monitored track on the main mix with an open pre-fader send to a cue on its first channel,
/// another track soloed, a look-ahead on the master fader: the solo silences the track's output
/// but not its pre-fader send, so no copy reaches the main mix and the cue plays at once.
#[test]
fn zz_adv_soloing_another_track_does_not_make_a_pre_fader_cue_wait() {
    for (punch, impulses) in adv_cases() {
        let mut s = Session::default();
        s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
        let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(other).unwrap().mixer.solo = true;
        let (t, mut eng) = adv_listening_track(&mut s, Route::Main, punch);
        let send = soundcraft_model::SendSlot { level_db: 0.0, pre_fader: true, ..soundcraft_model::SendSlot::new(Route::Hardware("Cue".into())) };
        s.track_mut(t).unwrap().mixer.sends[0] = Some(send);
        let (main, physical) = adv_render(&s, &mut eng, impulses);
        assert_eq!(impulse_at(&main), Vec::<usize>::new(), "punch {punch:?}: the solo silences the main mix copy");
        assert_eq!(impulse_at(&physical[0]), impulses.to_vec(), "punch {punch:?}: the pre-fader cue plays the input at once");
    }
}

/// A monitored input sent to a cue on the main mix's first channel and, by a bus, to an aux with
/// no latency that has only a pre-fader send to the main mix, while an unrelated aux has a
/// look-ahead: a pre-fader send is not lined up with the other auxes, so the input reaches the
/// main mix at once and the cue plays it at once too.
#[test]
fn zz_adv_aux_pre_fader_send_to_the_main_mix_is_not_aligned_for_the_cue() {
    for (punch, impulses) in adv_cases() {
        let mut s = Session::default();
        s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
        let bus = s.add_bus("Dry Bus", ChannelFormat::Mono);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Dry"));
        let a = &mut s.track_mut(aux).unwrap().mixer;
        (a.input, a.output) = (Route::Bus(bus), Route::None);
        a.sends[0] = Some(soundcraft_model::SendSlot { level_db: 0.0, pre_fader: true, ..soundcraft_model::SendSlot::new(Route::Main) });
        let slow_bus = s.add_bus("Slow Bus", ChannelFormat::Mono);
        let slow = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Slow"));
        let a = &mut s.track_mut(slow).unwrap().mixer;
        (a.input, a.output) = (Route::Bus(slow_bus), Route::Main);
        a.inserts[0] = Some(lookahead());
        let (t, mut eng) = adv_listening_track(&mut s, Route::Hardware("Cue".into()), punch);
        s.track_mut(t).unwrap().mixer.sends[0] =
            Some(soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Bus(bus)) });
        let (main, physical) = adv_render(&s, &mut eng, impulses);
        assert_eq!(impulse_at(&main), impulses.to_vec(), "punch {punch:?}: the pre-fader send reaches the main mix at once");
        assert_eq!(impulse_at(&physical[0]), impulses.to_vec(), "punch {punch:?}: the cue plays the input at once");
    }
}

/// A monitored input on the main mix and sent to a cue on its first channel, with a look-ahead
/// on the master fader: input monitoring switched off while the input is still waiting for the
/// master inserts drops what the cue holds of it, as it does without that wait (the master
/// fader's own look-ahead still plays it on the main mix).
#[test]
fn zz_adv_switching_monitoring_off_drops_the_input_still_waiting() {
    let mut s = Session::default();
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
    let (t, mut eng) = adv_listening_track(&mut s, Route::Main, None);
    let send = soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Hardware("Cue".into())) };
    s.track_mut(t).unwrap().mixer.sends[0] = Some(send);
    let mut out = vec![vec![0.0f32; 512]; 2];
    // The impulse at 400 plays at 640, in the next block, unless monitoring stops first.
    for (pos, monitored) in [(0, true), (512, false)] {
        s.track_mut(t).unwrap().mixer.input_monitor = monitored;
        let mut input = vec![0.0f32; 512];
        if pos == 0 {
            input[400] = 0.25;
        }
        eng.input = vec![input];
        eng.clear_hardware_output(512);
        eng.render(&s, pos, 512, &mut out);
        if pos > 0 {
            assert_eq!(impulse_at(&eng.hardware_output()[0][..512]), Vec::<usize>::new(), "the cue");
        }
    }
}

/// An aux that plays a hardware input, to a cue on the main mix's first channel and sent to the
/// main mix, with a look-ahead on the master fader: both copies wait for it, as on the main mix.
#[test]
fn zz_adv_aux_on_a_hardware_input_keeps_its_output_wait() {
    let mut s = Session::default();
    s.edit.click = false;
    s.edit.delay_compensation = true;
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Talkback"));
    let a = &mut s.track_mut(aux).unwrap().mixer;
    a.input = Route::Hardware("In 1".into());
    a.output = Route::Hardware("Cue".into());
    a.sends[0] = Some(soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Main) });
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_hardware_channels(4);
    let (main, physical) = adv_render(&s, &mut eng, &[1100]);
    assert_eq!(impulse_at(&main), vec![1340], "the main mix waits for the master look-ahead");
    assert_eq!(impulse_at(&physical[0]), vec![1340], "the cue lines up with it");
}

/// Random small routings around a monitored (or punched) input. It reaches the main mix by any
/// of: its output, a send, a subgroup aux (by output, or by a send muted but unmuted by its
/// automation), or two auxes deep; several at once. Its cue is a path on the main mix's first
/// channel, on its own channel, or one that shares a channel only with another path on the main
/// mix's second channel (which the track plays on too, or not). Look-aheads on the master, the
/// subgroup and an unrelated effects aux, and a decoy muted send to the main mix that must count
/// for nothing. The main mix hears one
/// copy per way there, each where delay compensation puts it (the dry input at once, a copy
/// through auxes after their alignment: the documented limit for a track routed both ways). The
/// cue's copy plays at once, unless it shares channels with the main mix: then it lands with the
/// earliest copy there (the dry input when it plays there directly), as far as the cue's own wait
/// reaches (one aux level). Every device channel hears only those times.
#[test]
fn zz_adv_random_routings_hear_a_monitored_input_where_documented() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut pick = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for case in 0..400 {
        let (master_la, layout, fx, fx_la, fx_to_cue) = (pick(2) == 1, pick(3), pick(2) == 1, pick(2) == 1, pick(2) == 1);
        let (group_la, cue_by_output, decoy, punched) = (pick(2) == 1, pick(2) == 1, pick(2) == 1, pick(2) == 1);
        // In the third layout, whether the track plays on the cue's neighbour on the main mix.
        let plays_neighbour = pick(2) == 1;
        // The ways to the main mix: output to it, a send to it, output to the subgroup, an
        // automation-unmuted send to the subgroup, a send two auxes deep.
        let ways: Vec<bool> = (0..5).map(|_| pick(3) == 0).collect();
        let mut s = Session::default();
        // The path the track's cue copy goes to, and its device channel.
        let (cue, cue_ch) = match layout {
            0 => ("Cue", 0usize),
            1 => ("Cue", 2),
            _ => ("Cue2", 2),
        };
        let (first, format) = if layout == 2 { (1u16, ChannelFormat::Stereo) } else { (cue_ch as u16, ChannelFormat::Mono) };
        s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: first, format });
        if layout == 2 {
            s.outputs.push(soundcraft_model::OutputPath { name: "Cue2".into(), first_channel: 2, format: ChannelFormat::Mono });
        }
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        if master_la {
            s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
        }
        let group = s.add_bus("Group", ChannelFormat::Mono);
        let g = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Sub"));
        let a = &mut s.track_mut(g).unwrap().mixer;
        (a.input, a.output) = (Route::Bus(group), Route::Main);
        if group_la {
            a.inserts[0] = Some(lookahead());
        }
        let deep = s.add_bus("Deep", ChannelFormat::Mono);
        let d = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Deep"));
        let a = &mut s.track_mut(d).unwrap().mixer;
        (a.input, a.output) = (Route::Bus(deep), Route::Bus(group));
        if fx {
            let fx_bus = s.add_bus("Fx", ChannelFormat::Mono);
            let f = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Fx"));
            let a = &mut s.track_mut(f).unwrap().mixer;
            a.input = Route::Bus(fx_bus);
            a.output = if fx_to_cue { Route::Hardware("Cue".into()) } else { Route::Main };
            if fx_la {
                a.inserts[0] = Some(lookahead());
            }
        }
        let output = if ways[0] {
            Route::Main
        } else if ways[2] {
            Route::Bus(group)
        } else if cue_by_output {
            Route::Hardware(cue.into())
        } else {
            Route::None
        };
        let cue_by_send = output != Route::Hardware(cue.into());
        // In both blocks a punch edge splits, apart by more than the longest wait.
        let (impulses, punch): (&[usize], _) = if punched { (&[1100, 2100], Some(ADV_PUNCH)) } else { (&[1100], None) };
        let (t, mut eng) = adv_listening_track(&mut s, output.clone(), punch);
        let open = |to: Route| soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(to) };
        let tr = s.track_mut(t).unwrap();
        tr.mixer.sends[0] = ways[1].then(|| open(Route::Main));
        tr.mixer.sends[1] = ways[3].then(|| soundcraft_model::SendSlot { mute: true, ..open(Route::Bus(group)) });
        if ways[3] {
            tr.lane_mut(&AutoParam::SendMute(1)).points.push(soundcraft_model::AutomationPoint { at: 0, value: 0.0 });
        }
        tr.mixer.sends[2] = ways[4].then(|| open(Route::Bus(deep)));
        tr.mixer.sends[3] = cue_by_send.then(|| open(Route::Hardware(cue.into())));
        tr.mixer.sends[4] = decoy.then(|| soundcraft_model::SendSlot { mute: true, ..open(Route::Main) });
        tr.mixer.sends[5] = (layout == 2 && plays_neighbour).then(|| open(Route::Hardware("Cue".into())));
        // When each way reaches the main mix's sum, then the master's look-ahead.
        let lat = |on: bool| if on { 240 } else { 0 };
        // With the cue on its own channels (the second layout) no monitored input is heard on a path
        // that shares the main mix's, so the independent-path plan lines up each route by the
        // latency along it: a copy through auxes waits the subgroup's, also two levels deep, and
        // the effects aux it does not play on counts for nothing.
        let planned = layout == 1;
        let aux = lat(group_la || (fx && fx_la && !planned));
        let direct = ways[0] || ways[1];
        let grouped = (output == Route::Bus(group)) || ways[3];
        let deep_wait = if planned { aux } else { 2 * aux };
        let arrivals: Vec<usize> =
            [(direct, 0), (grouped, aux), (ways[4], deep_wait)].iter().filter(|(on, _)| *on).map(|&(_, at)| at + lat(master_la)).collect();
        let mut main_at = arrivals.clone();
        main_at.sort_unstable();
        main_at.dedup();
        let shares_main = layout == 0 || (layout == 2 && plays_neighbour);
        // The cue's whole wait there: the aux returns and the master's look-ahead.
        let cue_wait = if shares_main { aux + lat(master_la) } else { 0 };
        let cue_at = match main_at.first() {
            Some(&earliest) if shares_main => earliest.min(cue_wait),
            _ => 0,
        };
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut device = vec![Vec::new(); 4];
        let (mut main, mut cue_heard) = (Vec::new(), Vec::new());
        for pos in (0..4096).step_by(512) {
            let mut input = vec![0.0f32; 512];
            for &at in impulses.iter().filter(|&&at| (pos..pos + 512).contains(&at)) {
                input[at - pos] = 0.25;
            }
            eng.input = vec![input];
            eng.clear_hardware_output(512);
            eng.render(&s, pos as i64, 512, &mut out);
            let hw = eng.hardware_output();
            for (c, dst) in device.iter_mut().enumerate() {
                let on = out.get(c).map_or(&[][..], |x| &x[..512]);
                dst.extend((0..512).map(|i| hw[c][i] + on.get(i).copied().unwrap_or(0.0)));
            }
            main.extend_from_slice(&out[0][..512]);
            cue_heard.extend_from_slice(&hw[cue_ch][..512]);
        }
        let what = format!(
            "case {case}: master {master_la}, layout {layout}, fx {fx}/{fx_la}/to cue {fx_to_cue}, neighbour {plays_neighbour}, ways {ways:?}, group {group_la}, cue by output {}, decoy {decoy}, punched {punched}",
            !cue_by_send
        );
        let within = |ch: &[f32], at: usize| impulse_at(ch.get(at..at + 900).unwrap_or(&[]));
        for &at in impulses {
            assert_eq!(within(&main, at), main_at, "{what}: the main mix's copies of {at}");
            assert_eq!(within(&cue_heard, at), vec![cue_at], "{what}: the cue's copy of {at}");
            for (c, ch) in device.iter().enumerate() {
                let heard = within(ch, at);
                assert!(heard.iter().all(|x| main_at.contains(x) || *x == cue_at), "{what}: impulse {at} on channel {c} at {heard:?}");
            }
        }
    }
}

/// A track that only plays (no input) keeps its whole wait in one line, so a change in its way to
/// the main mix during playback (a muted send to it unmuted, a send added, its output moved there)
/// leaves its cue on the main mix's first channel as it was: every clip impulse once, after the
/// master's look-ahead, none repeated or lost.
#[test]
fn zz_adv_a_playing_tracks_routing_change_leaves_its_cue_whole() {
    for change in ["unmute", "add send", "output"] {
        let mut s = Session::default();
        s.edit.click = false;
        s.edit.delay_compensation = true;
        s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
        let mut clip = vec![0.0f32; 4096];
        for at in (40..4096).step_by(100) {
            clip[at] = 0.25;
        }
        s.pool.insert(SourceId(940), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![clip] })));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "i", SourceId(940), 0, 0, 4096));
        tr.mixer.output = Route::None;
        let open = |to: Route| soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(to) };
        tr.mixer.sends[0] = Some(open(Route::Hardware("Cue".into())));
        if change == "unmute" {
            tr.mixer.sends[1] = Some(soundcraft_model::SendSlot { mute: true, ..open(Route::Main) });
        }
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_hardware_channels(4);
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut cue = Vec::new();
        for pos in (0..4096).step_by(512) {
            if pos == 1024 {
                let m = &mut s.track_mut(t).unwrap().mixer;
                match change {
                    "unmute" => m.sends[1].as_mut().unwrap().mute = false,
                    "add send" => m.sends[1] = Some(open(Route::Main)),
                    _ => m.output = Route::Main,
                }
            }
            eng.clear_hardware_output(512);
            eng.render(&s, pos as i64, 512, &mut out);
            cue.extend_from_slice(&eng.hardware_output()[0][..512]);
        }
        let want: Vec<usize> = (40..4096 - 240).step_by(100).map(|at| at + 240).collect();
        assert_eq!(impulse_at(&cue), want, "{change}: the cue's copy of every clip impulse, once");
    }
}

/// Changes in the middle of playback to a track on the main mix and on a cue that shares its first
/// channel (look-ahead 240 on the master; a subgroup with look-ahead 240): (a) armed, or the
/// option to hear armed tracks switched on; (b) armed, its way to the main mix changes; (c) input
/// monitoring switched on; (d) switched off while it hears; (e) heard, its send to the subgroup
/// unmuted and muted again. Every clip and input impulse carries its own level, so one heard twice
/// on the cue or on the main mix is a repeat: none may be.
#[test]
fn zz_adv_transitions_never_repeat_on_a_cue_sharing_the_main_mix() {
    let changes: [(&str, fn(&mut Session, TrackId)); 7] = [
        ("a: armed", |s, t| s.track_mut(t).unwrap().mixer.record_arm = true),
        ("a: option on", |s, _| s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true)),
        ("b: main send unmuted", |s, t| s.track_mut(t).unwrap().mixer.sends[1].as_mut().unwrap().mute = false),
        ("b: output to the subgroup", |s, t| s.track_mut(t).unwrap().mixer.output = Route::Bus(BusId(2))),
        ("c: monitor on", |s, t| s.track_mut(t).unwrap().mixer.input_monitor = true),
        ("d: monitor off", |s, t| s.track_mut(t).unwrap().mixer.input_monitor = false),
        ("e: subgroup send toggled", |s, t| {
            let send = s.track_mut(t).unwrap().mixer.sends[2].as_mut().unwrap();
            send.mute = !send.mute;
        }),
    ];
    for (name, change) in changes {
        let mut s = Session::default();
        s.edit.click = false;
        s.edit.delay_compensation = true;
        s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
        let group = s.add_bus("Group", ChannelFormat::Mono);
        assert_eq!(group, BusId(2));
        let g = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Sub"));
        let a = &mut s.track_mut(g).unwrap().mixer;
        (a.input, a.output, a.inserts[0]) = (Route::Bus(group), Route::Main, Some(lookahead()));
        let n = 16 * 512;
        // Clip impulses every 67 frames, input impulses every 61, each at its own level.
        let mut clip = vec![0.0f32; n];
        for (k, at) in (30..n).step_by(67).enumerate() {
            clip[at] = 0.0013 + 0.002 * k as f32;
        }
        s.pool.insert(SourceId(950), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![clip] })));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        let open = |to: Route| soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(to) };
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "i", SourceId(950), 0, 0, n as i64));
        tr.mixer.input = Route::Hardware("In 1".into());
        // (e) reaches the main mix only through the subgroup (both ways at once are two copies there,
        // a documented limit).
        tr.mixer.output = if name.starts_with("b") || name.starts_with("e") { Route::None } else { Route::Main };
        tr.mixer.sends[0] = Some(open(Route::Hardware("Cue".into())));
        tr.mixer.sends[1] = name.starts_with("b: main").then(|| soundcraft_model::SendSlot { mute: true, ..open(Route::Main) });
        tr.mixer.sends[2] = name.starts_with("e").then(|| soundcraft_model::SendSlot { mute: true, ..open(Route::Bus(group)) });
        if name.starts_with("e") {
            // Unmuted from the start: muted at the first change, unmuted at the second.
            tr.mixer.sends[2].as_mut().unwrap().mute = false;
        }
        match &name[..1] {
            "a" if name.contains("option") => tr.mixer.record_arm = true,
            "a" => s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true),
            "b" => {
                tr.mixer.record_arm = true;
                s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
            }
            "d" | "e" => tr.mixer.input_monitor = true,
            _ => {}
        }
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_hardware_channels(4);
        let mut out = vec![vec![0.0f32; 512]; 2];
        let (mut main, mut cue) = (Vec::new(), Vec::new());
        for pos in (0..n).step_by(512) {
            // Changes inside the run, twice for the toggles: at blocks 5 and 10.
            if pos == 5 * 512 || (pos == 10 * 512 && name.starts_with("e")) {
                change(&mut s, t);
            }
            let mut input = vec![0.0f32; 512];
            for (k, at) in (0..n).step_by(61).enumerate().filter(|(_, at)| (pos..pos + 512).contains(at)) {
                input[at - pos] = 0.001 * (k + 1) as f32 * 2.0;
            }
            eng.input = vec![input];
            eng.clear_hardware_output(512);
            eng.render(&s, pos as i64, 512, &mut out);
            main.extend_from_slice(&out[0][..512]);
            cue.extend_from_slice(&eng.hardware_output()[0][..512]);
        }
        for (what, ch) in [("cue", &cue), ("main mix", &main)] {
            let mut levels: Vec<(f32, usize)> = impulse_at(ch).into_iter().map(|i| (ch[i].abs(), i)).collect();
            levels.sort_by(|x, y| x.0.total_cmp(&y.0));
            for pair in levels.windows(2) {
                assert!(pair[1].0 - pair[0].0 > 1e-4, "{name}: on the {what}, one impulse at {} and again at {}", pair[0].1, pair[1].1);
            }
        }
    }
}

/// Input monitoring switched on during playback, on a track with a send to a reverb bus and one to
/// a cue that shares the main mix's channels: none of its lines or buffers is made or moved in
/// that block or after (they were made ahead, on the control side).
#[test]
fn zz_adv_monitoring_on_with_a_bus_send_takes_no_memory() {
    let mut s = Session::default();
    s.edit.click = false;
    s.edit.delay_compensation = true;
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
    let verb = s.add_bus("Verb", ChannelFormat::Mono);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Verb"));
    let a = &mut s.track_mut(aux).unwrap().mixer;
    (a.input, a.output, a.inserts[0]) = (Route::Bus(verb), Route::Main, Some(lookahead()));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let open = |to: Route| soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(to) };
    let m = &mut s.track_mut(t).unwrap().mixer;
    m.input = Route::Hardware("In 1".into());
    m.output = Route::Main;
    m.sends[0] = Some(open(Route::Bus(verb)));
    m.sends[1] = Some(open(Route::Hardware("Cue".into())));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_hardware_channels(4);
    let mut out = vec![vec![0.0f32; 512]; 2];
    let places = |eng: &MixEngine| {
        let st = &eng.strips[&t];
        let lines = st.send_kept.iter().map(|l| &l.bufs).chain(st.send_extra.iter().map(|l| &l.bufs));
        let mut p = st.places();
        p.extend(lines.flat_map(|b| std::iter::once(strip::place(b)).chain(b.iter().map(strip::place))));
        p
    };
    for pos in (0..8 * 512).step_by(512) {
        eng.input = vec![vec![0.1; 512]];
        if pos == 2 * 512 {
            let before = places(&eng);
            s.track_mut(t).unwrap().mixer.input_monitor = true;
            eng.render(&s, pos as i64, 512, &mut out);
            assert_eq!(places(&eng), before, "monitoring on made or moved a line");
            continue;
        }
        eng.render(&s, pos as i64, 512, &mut out);
    }
    assert!(eng.strips[&t].hears);
}

/// The monitored input's exemption is its own: a track playing back during the same pass still
/// waits for the latent track (#1766 review).
#[test]
fn playback_still_waits_for_a_latent_track_while_an_input_is_monitored() {
    check_monitored_playback(false);
}

#[test]
fn a_live_input_skips_only_its_own_wait_through_two_shared_returns() {
    check_monitored_playback(true);
}

fn check_monitored_playback(shared: bool) {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    let mut imp = vec![0.0f32; 48_000];
    imp[1000] = 1.0;
    s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![imp] })));
    let latent = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(latent).unwrap().mixer.inserts[0] = Some(Insert::new("maximizer"));
    let played = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let cid = s.new_clip_id();
    let t = s.track_mut(played).unwrap();
    t.playlist_mut().unwrap().clips.push(Clip::audio(cid, "i", SourceId(900), 0, 0, 48_000));
    t.mixer.pan = vec![-1.0];
    let mon = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let t = s.track_mut(mon).unwrap();
    t.mixer.input = Route::Hardware("In 1".into());
    t.mixer.input_monitor = true;
    t.mixer.pan = vec![1.0];
    if shared {
        let first = s.add_bus("Shared", ChannelFormat::Stereo);
        let second = s.add_bus("Return", ChannelFormat::Stereo);
        for id in [mon, played] {
            s.track_mut(id).unwrap().mixer.output = Route::Bus(first);
        }
        for (bus, output) in [(first, Route::Bus(second)), (second, Route::Main)] {
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
            let m = &mut s.track_mut(aux).unwrap().mixer;
            m.input = Route::Bus(bus);
            m.output = output;
        }
    }
    let mut eng = MixEngine::new(48_000.0, 512);
    let (mut left, mut right) = (None, None);
    for b in 0..16 {
        let mut input = vec![0.0f32; 512];
        if b == 2 {
            input[100] = 0.5;
        }
        eng.input = vec![input];
        let mut out = vec![vec![0.0f32; 512]; 2];
        eng.render(&s, b * 512, 512, &mut out);
        let at = |c: &[f32]| c.iter().position(|x| x.abs() > 0.05).map(|i| b as usize * 512 + i);
        left = left.or(at(&out[0]));
        right = right.or(at(&out[1]));
    }
    let lat = soundcraft_dsp::create("maximizer").unwrap().latency();
    assert!(lat > 0, "test needs a latent plugin");
    assert_eq!(left, Some(1000 + lat), "the played track waits for the latent track");
    assert_eq!(right, Some(2 * 512 + 100), "the monitored input does not");
}

/// The input heard inside a punch did not wait. After the punch-out the track waits for the latent
/// ones again, and must not play the last of that input a second time.
#[test]
fn an_input_heard_in_a_punch_is_not_heard_twice_after_it() {
    for latent_aux in [false, true] {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        s.edit.click = false;
        s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
        let latent = s.add_track(if latent_aux { TrackKind::Aux } else { TrackKind::Audio }, ChannelFormat::Mono, None);
        s.track_mut(latent).unwrap().mixer.inserts[0] = Some(Insert::new("maximizer"));
        let armed = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let t = s.track_mut(armed).unwrap();
        t.mixer.input = Route::Hardware("In 1".into());
        t.mixer.record_arm = true;
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.recording = true;
        eng.punch = Some(Range::new(0, 4 * 512));
        let mut loudest = [0.0f32; 2];
        for b in 0..8 {
            eng.input = vec![vec![0.5; 512]];
            let mut out = vec![vec![0.0f32; 512]; 2];
            eng.render(&s, b * 512, 512, &mut out);
            let max = &mut loudest[usize::from(b >= 4)];
            *max = out[0].iter().fold(*max, |m, x| m.max(x.abs()));
        }
        assert!(loudest[0] > 0.05, "the input is heard inside the punch");
        assert_eq!(loudest[1], 0.0, "and again after it (latent aux: {latent_aux})");
    }
}

/// An armed track plays its clips before a punch-in: there it waits for the latent track like any
/// other. Its input, heard inside the punch, does not wait.
#[test]
fn an_armed_track_waits_for_a_latent_track_until_it_hears_its_input() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut imp = vec![0.0f32; 48_000];
    imp[1000] = 1.0;
    s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![imp] })));
    let latent = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(latent).unwrap().mixer.inserts[0] = Some(Insert::new("maximizer"));
    let armed = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let cid = s.new_clip_id();
    let t = s.track_mut(armed).unwrap();
    t.playlist_mut().unwrap().clips.push(Clip::audio(cid, "i", SourceId(900), 0, 0, 48_000));
    t.mixer.input = Route::Hardware("In 1".into());
    t.mixer.record_arm = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.recording = true;
    eng.punch = Some(Range::new(8 * 512, 12 * 512));
    let mut heard = Vec::new();
    for b in 0..12 {
        let mut input = vec![0.0f32; 512];
        if b == 10 {
            input[100] = 0.5;
        }
        eng.input = vec![input];
        let mut out = vec![vec![0.0f32; 512]; 2];
        eng.render(&s, b * 512, 512, &mut out);
        heard.extend(out[0].iter().enumerate().filter(|(_, x)| x.abs() > 0.05).map(|(i, _)| b as usize * 512 + i));
    }
    let lat = soundcraft_dsp::create("maximizer").unwrap().latency();
    assert!(lat > 0, "test needs a latent plugin");
    assert_eq!(heard, [1000 + lat, 10 * 512 + 100], "the clip waits, the input does not");
}

/// A punch-out need not fall on a block edge. The input up to the punch-out sample plays as it
/// comes in, with no wait, as the input before it in the punch did: the block it falls in does
/// not hold that input back for the latent track. After the punch-out the track waits again, and
/// none of that input plays a second time.
#[test]
fn an_input_heard_up_to_a_punch_out_inside_a_block_plays_without_a_wait() {
    let lat = soundcraft_dsp::create("maximizer").unwrap().latency();
    assert!(lat > 0, "test needs a latent plugin");
    for latent_aux in [false, true] {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        s.edit.click = false;
        s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
        let latent = s.add_track(if latent_aux { TrackKind::Aux } else { TrackKind::Audio }, ChannelFormat::Mono, None);
        s.track_mut(latent).unwrap().mixer.inserts[0] = Some(Insert::new("maximizer"));
        let armed = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let t = s.track_mut(armed).unwrap();
        t.mixer.input = Route::Hardware("In 1".into());
        t.mixer.record_arm = true;
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.recording = true;
        let out_at = 4 * 512 + 128;
        eng.punch = Some(Range::new(0, out_at as i64));
        let mut heard = Vec::new();
        for b in 0..8 {
            eng.input = vec![vec![0.5; 512]];
            let mut out = vec![vec![0.0f32; 512]; 2];
            eng.render(&s, b * 512, 512, &mut out);
            heard.extend_from_slice(&out[0]);
        }
        let level = heard[out_at - 129];
        assert!(level > 0.05, "the input is heard inside the punch");
        for (i, x) in heard.iter().enumerate().take(out_at).skip(4 * 512) {
            assert!((x - level).abs() < 1e-6, "sample {i}, before the punch-out: {x}, want the input's {level} (latent aux: {latent_aux})");
        }
        let again: Vec<_> = heard.iter().enumerate().skip(out_at).filter(|(_, x)| x.abs() > 1e-6).map(|(i, _)| i).collect();
        assert!(again.is_empty(), "after the punch-out the input plays again at {again:?} (latent aux: {latent_aux})");
    }
}

/// A punch-in need not fall on a block edge either. Up to the punch-in sample the armed track plays
/// its clip lined up with the latent track, as in the blocks before; from it, its input with no
/// wait.
#[test]
fn a_punch_in_inside_a_block_keeps_the_clip_lined_up_until_the_input_starts() {
    let lat = soundcraft_dsp::create("maximizer").unwrap().latency();
    assert!(lat > 0, "test needs a latent plugin");
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    // A ramp, so a clip sample heard early or late shows.
    let ramp: Vec<f32> = (0..48_000).map(|i| i as f32 / 48_000.0).collect();
    s.pool.insert(SourceId(901), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp.clone()] })));
    let latent = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(latent).unwrap().mixer.inserts[0] = Some(Insert::new("maximizer"));
    let armed = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let cid = s.new_clip_id();
    let t = s.track_mut(armed).unwrap();
    t.playlist_mut().unwrap().clips.push(Clip::audio(cid, "ramp", SourceId(901), 0, 0, 48_000));
    t.mixer.input = Route::Hardware("In 1".into());
    t.mixer.record_arm = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.recording = true;
    let in_at = 4 * 512 + 128;
    eng.punch = Some(Range::new(in_at as i64, 8 * 512));
    let mut heard = Vec::new();
    for b in 0..8 {
        eng.input = vec![vec![-0.5; 512]];
        let mut out = vec![vec![0.0f32; 512]; 2];
        eng.render(&s, b * 512, 512, &mut out);
        heard.extend_from_slice(&out[0]);
    }
    // The track's gain into the left side, from a clip sample before the punch.
    let gain = heard[3 * 512] / ramp[3 * 512 - lat];
    assert!(gain > 0.1, "the clip is heard before the punch");
    for (i, x) in heard.iter().enumerate().take(in_at).skip(4 * 512) {
        let want = gain * ramp[i - lat];
        assert!((x - want).abs() < 1e-5, "sample {i}, before the punch-in: {x}, want the clip lined up, {want}");
    }
    let input = heard[in_at + 300];
    assert!(input < -0.05, "the input is heard in the punch");
    for (i, x) in heard.iter().enumerate().take(8 * 512).skip(in_at) {
        assert!((x - input).abs() < 1e-6, "sample {i}, in the punch: {x}, want the input's {input} without a wait");
    }
}

/// In a block a punch-out splits, the input frames play without a wait, so what is read after the
/// alignment follows them at their own time, as in a block that is all input: the track's pan on
/// its output, and its send's level. Both move at the same sample inside those frames.
#[test]
fn the_pan_and_sends_of_an_input_up_to_a_punch_out_inside_a_block_move_at_its_own_time() {
    let lat = soundcraft_dsp::create("maximizer").unwrap().latency();
    assert!(lat > 0, "test needs a latent plugin");
    let moves_at = 4 * 512 + 128;
    let out_at = 4 * 512 + 448;
    for by_send in [false, true] {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        s.edit.click = false;
        s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
        let latent = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(latent).unwrap().mixer.inserts[0] = Some(Insert::new("maximizer"));
        let armed = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let bus = s.add_bus("B", ChannelFormat::Stereo);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        let t = s.track_mut(armed).unwrap();
        t.mixer.input = Route::Hardware("In 1".into());
        t.mixer.record_arm = true;
        if by_send {
            // The send goes silent where it moves.
            t.mixer.output = Route::None;
            t.mixer.sends[0] = Some(soundcraft_model::SendSlot::new(Route::Bus(bus)));
            let l = t.lane_mut(&AutoParam::SendLevel(0));
            l.set_point(0, 0.0);
            l.set_point(moves_at as i64 - 1, 0.0);
            l.set_point(moves_at as i64, -144.0);
        } else {
            // The pan goes from hard left to hard right where it moves.
            let l = t.lane_mut(&AutoParam::Pan(0));
            l.set_point(0, -1.0);
            l.set_point(moves_at as i64 - 1, -1.0);
            l.set_point(moves_at as i64, 1.0);
        }
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.recording = true;
        eng.punch = Some(Range::new(512, out_at as i64));
        let mut left = Vec::new();
        for b in 0..6 {
            eng.input = vec![vec![0.5; 512]];
            let mut out = vec![vec![0.0f32; 512]; 2];
            eng.render(&s, b * 512, 512, &mut out);
            left.extend_from_slice(&out[0]);
        }
        assert!(left[moves_at - 1].abs() > 0.05, "before the move the input is heard on the left (by send: {by_send})");
        let late: Vec<_> = (moves_at..out_at).filter(|&i| left[i].abs() > 1e-6).collect();
        assert!(late.is_empty(), "by send: {by_send}: the move comes late, at {:?}..{:?} ({} samples)", late.first(), late.last(), late.len());
    }
}

const fn unsorted_param(id: &'static str) -> soundcraft_dsp::ParamInfo {
    soundcraft_dsp::ParamInfo {
        id,
        name: id,
        min: 0.0,
        max: 1.0,
        default: 0.5,
        unit: soundcraft_dsp::Unit::None,
        taper: soundcraft_dsp::Taper::Linear,
        choices: &[],
        automatable: true,
    }
}

/// Ids out of order, with a duplicate: the slot's id index must not depend on the plugin's order.
static UNSORTED_PARAMS: [soundcraft_dsp::ParamInfo; 5] =
    [unsorted_param("zeta"), unsorted_param("alpha"), unsorted_param("mid"), unsorted_param("alpha"), unsorted_param("Beta")];

static UNSORTED_INFO: soundcraft_dsp::PluginInfo = soundcraft_dsp::PluginInfo {
    id: "unsorted",
    name: "Unsorted",
    short_name: "Unsorted",
    category: soundcraft_dsp::Category::Other,
    params: &UNSORTED_PARAMS,
    is_instrument: false,
    audiosuite: false,
};

struct Unsorted(Box<dyn Plugin>);

impl Plugin for Unsorted {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        &UNSORTED_INFO
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.0.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.0.process(io, frames);
    }
}

#[test]
fn a_slot_finds_each_parameter_by_id_as_a_scan_would() {
    for id in ["gain", "subtractive_synth", "eq_7band"] {
        let Some(plugin) = super::instances::create_plugin(id) else { continue };
        let slot = super::strip::PluginSlot::test_instance(id.into(), 2, plugin);
        for (i, p) in slot.plugin.info().params.iter().enumerate() {
            assert_eq!(super::strip::plugin_param_index(&slot, p.id), Some(i), "{id}: {}", p.id);
        }
        assert_eq!(super::strip::plugin_param_index(&slot, "no such parameter"), None);
    }
    let Some(inner) = super::instances::create_plugin("gain") else { return };
    let slot = super::strip::PluginSlot::test_instance("unsorted".into(), 1, Box::new(Unsorted(inner)));
    let found: Vec<_> = ["zeta", "alpha", "mid", "Beta", "beta", "", "zz"].iter().map(|id| super::strip::plugin_param_index(&slot, id)).collect();
    assert_eq!(found, [Some(0), Some(1), Some(2), Some(4), None, None, None], "the first of two equal ids wins");
}

/// A mono track playing a `hz` sine at half scale for `frames`, in a 5.1 session.
fn surround_session_with_sine(hz: f32, frames: usize) -> (Session, TrackId) {
    let mut s = Session::default();
    s.outputs[0].format = ChannelFormat::Surround51;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let x: Vec<f32> = (0..frames).map(|i| 0.5 * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin()).collect();
    s.pool.insert(SourceId(1311), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![x] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "sine", SourceId(1311), 0, 0, frames as i64));
    (s, t)
}

/// The level of the second half of `x` (past the filter's settling), RMS.
fn settled_rms(x: &[f32]) -> f32 {
    let tail = &x[x.len() / 2..];
    (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt()
}

/// Issue #1311: with the session's LFE low-pass set, a panner's LFE send carries the low end
/// only; the speakers get the track as before, and without the setting nothing changes.
#[test]
fn the_lfe_low_pass_filters_the_panner_send_and_nothing_else() {
    let rear_with_lfe = SurroundPan { x: 1.0, y: -1.0, lfe_db: 0.0, ..SurroundPan::default() };
    let render = |hz: f32, lowpass: Option<f64>| {
        let (mut s, t) = surround_session_with_sine(hz, 48_000);
        s.track_mut(t).unwrap().mixer.surround = Some(rear_with_lfe);
        if let Some(corner) = lowpass {
            s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), corner);
        }
        render_range(&s, Range::new(0, 48_000), 480)
    };
    let source = 0.5 / std::f32::consts::SQRT_2;
    // Off: the send is the track as it is, at any frequency.
    for hz in [40.0, 1_000.0] {
        let out = render(hz, None);
        assert!((settled_rms(&out[3]) - source).abs() < 1e-3, "{hz} Hz unfiltered: {}", settled_rms(&out[3]));
    }
    // 120 Hz: 40 Hz passes, 120 Hz is 3 dB down, 1 kHz is more than 60 dB down.
    let (low, corner, high) = (render(40.0, Some(120.0)), render(120.0, Some(120.0)), render(1_000.0, Some(120.0)));
    assert!((settled_rms(&low[3]) / source - 1.0).abs() < 0.02, "40 Hz: {}", settled_rms(&low[3]) / source);
    assert!((settled_rms(&corner[3]) / source - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.02, "120 Hz: {}", settled_rms(&corner[3]) / source);
    assert!(settled_rms(&high[3]) / source < 1e-3, "1 kHz: {}", settled_rms(&high[3]) / source);
    // The speakers are untouched: the same samples as with the low-pass off.
    let unfiltered = render(1_000.0, None);
    for c in [0, 1, 2, 4, 5] {
        assert_eq!(high[c], unfiltered[c], "channel {c}");
    }
    assert!(settled_rms(&high[5]) > 0.3, "the rear right speaker plays the track");
}

/// The low-pass also takes a send's LFE feed, follows the send's level, and does not depend on
/// how the render is cut into blocks.
#[test]
fn the_lfe_low_pass_filters_send_feeds_in_any_block_size() {
    let build = |lowpass: bool| {
        let (mut s, t) = surround_session_with_sine(1_000.0, 24_000);
        let bus = s.add_bus("Sub", ChannelFormat::Surround51);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Surround51, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        let m = &mut s.track_mut(t).unwrap().mixer;
        let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
        send.level_db = -6.0;
        send.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() });
        m.sends[0] = Some(send);
        if lowpass {
            s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
        }
        s
    };
    let open = render_range(&build(false), Range::new(0, 24_000), 512);
    assert!(settled_rms(&open[3]) > 0.15, "the send reaches the LFE: {}", settled_rms(&open[3]));
    let by_512 = render_range(&build(true), Range::new(0, 24_000), 512);
    let by_64 = render_range(&build(true), Range::new(0, 24_000), 64);
    assert!(settled_rms(&by_512[3]) < settled_rms(&open[3]) * 1e-3, "1 kHz is filtered out of the send: {}", settled_rms(&by_512[3]));
    let apart = by_512[3].iter().zip(&by_64[3]).fold(0.0f32, |a, (x, y)| a.max((x - y).abs()));
    assert!(apart < 1e-6, "block size changes the LFE by {apart}");
}

/// A feed that sat out some blocks (the low-pass switched off) starts clean when it comes back:
/// nothing of the audio it filtered before rings on.
#[test]
fn the_lfe_low_pass_forgets_what_it_filtered_while_it_was_off() {
    let (mut s, t) = surround_session_with_sine(60.0, 1_024);
    s.track_mut(t).unwrap().mixer.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() });
    s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
    let mut off = s.clone();
    off.edit.values.remove(LFE_LOWPASS_KEY);
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut block = |s: &Session, pos: i64| {
        let mut out = vec![vec![0.0f32; 512]; 6];
        eng.render(s, pos, 512, &mut out);
        out[3].iter().fold(0.0f32, |a, x| a.max(x.abs()))
    };
    assert!(block(&s, 0) > 0.1, "the tone reaches the LFE");
    // The low-pass goes off for the clip's last block, and comes back after the clip has ended.
    assert!(block(&off, 512) > 0.1);
    assert_eq!(block(&s, 1_024), 0.0, "no tail of the first block");
    // Left on, the filter does ring past the clip's end: that tail is the filter's own.
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut block = |pos: i64| {
        let mut out = vec![vec![0.0f32; 512]; 6];
        eng.render(&s, pos, 512, &mut out);
        out[3].iter().fold(0.0f32, |a, x| a.max(x.abs()))
    };
    block(0);
    block(512);
    assert!(block(1_024) > 1e-4, "the running filter rings out");
}

/// A track made inactive is left out of its blocks; active again, its LFE feed starts clean.
#[test]
fn the_lfe_low_pass_forgets_what_it_filtered_before_the_track_was_inactive() {
    let (mut s, t) = surround_session_with_sine(60.0, 1_024);
    s.track_mut(t).unwrap().mixer.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() });
    s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
    let mut inactive = s.clone();
    inactive.track_mut(t).unwrap().inactive = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    // The feed's buffer is sized when the engine takes the session in, before any block.
    eng.sync(&s);
    assert_eq!(eng.strips[&t].lfe.out.buf.first().map(Vec::len), Some(512));
    let mut block = |s: &Session, pos: i64| {
        let mut out = vec![vec![0.0f32; 512]; 6];
        eng.render(s, pos, 512, &mut out);
        out[3].iter().fold(0.0f32, |a, x| a.max(x.abs()))
    };
    assert!(block(&s, 0) > 0.1, "the tone reaches the LFE");
    // Inactive for the clip's last block, and active again after the clip has ended.
    assert_eq!(block(&inactive, 512), 0.0);
    assert_eq!(block(&s, 1_024), 0.0, "no tail of the first block");
}

/// Mute automation silences the filtered LFE feed with the rest of the track, to the sample,
/// on the output and on a send, and behind an insert that delays the track.
#[test]
fn the_lfe_low_pass_does_not_ring_into_a_mute_automation_gate() {
    let build = |send: bool, late: bool, mute: bool| {
        let (mut s, t) = surround_session_with_sine(60.0, 4_800);
        if late {
            let mut insert = Insert::new("compressor");
            insert.params.insert("ratio".into(), 1.0);
            insert.params.insert("lookahead".into(), 5.0);
            s.track_mut(t).unwrap().mixer.inserts[0] = Some(insert);
        }
        let pan = SurroundPan { lfe_db: 0.0, ..SurroundPan::default() };
        if send {
            let bus = s.add_bus("Sub", ChannelFormat::Surround51);
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Surround51, None);
            s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
            let mut slot = soundcraft_model::SendSlot::new(Route::Bus(bus));
            slot.level_db = 0.0;
            slot.surround = Some(pan);
            s.track_mut(t).unwrap().mixer.sends[0] = Some(slot);
        } else {
            s.track_mut(t).unwrap().mixer.surround = Some(pan);
        }
        s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
        if mute {
            let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::Mute);
            for (at, value) in [(0, 0.0), (999, 0.0), (1_000, 1.0), (1_999, 1.0), (2_000, 0.0)] {
                lane.set_point(at, value);
            }
        }
        s
    };
    for (send, late) in [(false, false), (true, false), (false, true), (true, true)] {
        let open = render_range(&build(send, late, false), Range::new(0, 4_800), 512);
        for block in [64, 512] {
            let gated = render_range(&build(send, late, true), Range::new(0, 4_800), block);
            assert_eq!(gated[3][..1_000], open[3][..1_000], "send {send}, late {late}, block {block}: before the mute");
            let peak = |x: &[f32]| x.iter().fold(0.0f32, |a, v| a.max(v.abs()));
            assert!(peak(&open[3][1_000..2_000]) > 0.1, "send {send}, late {late}: unmuted, the LFE plays: {}", peak(&open[3][1_000..2_000]));
            assert!(gated[3][1_000..2_000].iter().all(|x| *x == 0.0), "send {send}, late {late}, block {block}: silent while muted");
            assert!(peak(&gated[3][2_000..]) > 0.1, "send {send}, late {late}, block {block}: back after the mute");
        }
    }
}

/// The mute automation of the track's VCA Master silences the filtered LFE feed too.
#[test]
fn the_lfe_low_pass_does_not_ring_into_the_mute_automation_of_a_vca_master() {
    let (mut s, t) = surround_session_with_sine(60.0, 4_800);
    s.track_mut(t).unwrap().mixer.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() });
    s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.vca = Some(vca.0);
    let lane = s.track_mut(vca).unwrap().lane_mut(&AutoParam::Mute);
    lane.set_point(999, 0.0);
    lane.set_point(1_000, 1.0);
    let lfe = render_range(&s, Range::new(0, 4_800), 512).swap_remove(3);
    assert!(lfe[..1_000].iter().any(|x| x.abs() > 0.1), "the tone reaches the LFE");
    assert!(lfe[1_000..].iter().all(|x| *x == 0.0), "silent while muted");
}

/// The Mute key silences the filtered LFE feed with the rest of the track: the low-pass does not
/// ring on into the muted block.
#[test]
fn the_lfe_low_pass_does_not_ring_on_after_the_mute_key() {
    let (mut s, t) = surround_session_with_sine(60.0, 4_800);
    s.track_mut(t).unwrap().mixer.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() });
    s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
    let mut muted = s.clone();
    muted.track_mut(t).unwrap().mixer.mute = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut block = |s: &Session, pos: i64| {
        let mut out = vec![vec![0.0f32; 512]; 6];
        eng.render(s, pos, 512, &mut out);
        out.iter().map(|c| c.iter().fold(0.0f32, |a, x| a.max(x.abs()))).collect::<Vec<_>>()
    };
    assert!(block(&s, 0)[3] > 0.1, "the tone reaches the LFE");
    assert_eq!(block(&muted, 512), vec![0.0; 6], "muted: every channel silent, the LFE too");
    assert_eq!(block(&muted, 1_024), vec![0.0; 6]);
    assert!(block(&s, 1_536)[3] > 0.1, "and back with the track");
}

/// A track whose output is delayed for alignment is muted for one block and unmuted: the muted
/// block comes out that delay later, and the filtered LFE feed is silent for those frames, as the
/// rest of the track is. Before, the feed was let through from the block that unmuted the track.
#[test]
fn the_lfe_low_pass_follows_a_short_mute_through_the_alignment_delay() {
    let (mut s, t) = surround_session_with_sine(60.0, 9_600);
    s.track_mut(t).unwrap().mixer.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() });
    s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
    // A latent insert on another track delays this one.
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let cid = s.new_clip_id();
    let tr = s.track_mut(other).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "late", SourceId(1311), 0, 9_600, 64));
    tr.mixer.inserts[0] = Some(Insert::new("maximizer"));
    let delay = soundcraft_dsp::create("maximizer").unwrap().latency();
    assert!(delay > 0 && !delay.is_multiple_of(512), "the test needs a delay that is not whole blocks: {delay}");
    let mut muted = s.clone();
    muted.track_mut(t).unwrap().mixer.mute = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![Vec::new(); 6];
    let muted_block = 6;
    for b in 0..14 {
        let mut block = vec![vec![0.0f32; 512]; 6];
        eng.render(if b == muted_block { &muted } else { &s }, b as i64 * 512, 512, &mut block);
        out.iter_mut().zip(block).for_each(|(o, c)| o.extend(c));
    }
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |a, v| a.max(v.abs()));
    let fronts = |r: std::ops::Range<usize>| [0, 1, 2, 4, 5].iter().map(|c| peak(&out[*c][r.clone()])).fold(0.0f32, f32::max);
    let silent = muted_block * 512 + delay..(muted_block + 1) * 512 + delay;
    assert!(fronts(silent.start - 512..silent.start) > 0.1 && fronts(silent.end..silent.end + 512) > 0.1, "the track plays around the mute");
    assert_eq!(fronts(silent.clone()), 0.0, "the muted block comes out the delay later");
    assert!(peak(&out[3][silent.start - 512..silent.start]) > 0.1, "the LFE plays up to the mute");
    assert_eq!(peak(&out[3][silent.clone()]), 0.0, "the LFE is silent with the track");
    assert!(peak(&out[3][silent.end..silent.end + 512]) > 0.1, "and back with it");
}

/// A send pointed at another bus takes none of what its low-pass filtered for the first one along:
/// the new bus gets what the track plays from then on, as it does with the low-pass off.
#[test]
fn the_lfe_low_pass_of_a_send_forgets_the_bus_it_was_sent_to_before() {
    let (mut s, t) = surround_session_with_sine(60.0, 512);
    let mut buses = Vec::new();
    for name in ["Sub A", "Sub B"] {
        let bus = s.add_bus(name, ChannelFormat::Surround51);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Surround51, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        buses.push(bus);
    }
    let send_to = |s: &Session, bus| {
        let mut s = s.clone();
        let mut slot = soundcraft_model::SendSlot::new(Route::Bus(bus));
        slot.level_db = 0.0;
        slot.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() });
        s.track_mut(t).unwrap().mixer.sends[0] = Some(slot);
        s
    };
    s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
    let (first, second) = (send_to(&s, buses[0]), send_to(&s, buses[1]));
    let lfe_after = |then: &Session| {
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut out = vec![vec![0.0f32; 512]; 6];
        eng.render(&first, 0, 512, &mut out);
        assert!(out[3].iter().any(|x| x.abs() > 0.05), "the send reaches the LFE");
        // The clip has ended: nothing new is sent.
        out.iter_mut().for_each(|c| c.fill(0.0));
        eng.render(then, 512, 512, &mut out);
        out[3].iter().fold(0.0f32, |a, x| a.max(x.abs()))
    };
    assert!(lfe_after(&first) > 0.001, "left where it is, the low-pass rings out in its bus");
    assert_eq!(lfe_after(&second), 0.0, "the other bus was sent nothing");
}

/// A track whose output is moved to a bus takes none of what its low-pass filtered for the main mix
/// along: the bus gets what the track plays from then on, as it does with the low-pass off.
#[test]
fn the_lfe_low_pass_of_an_output_forgets_where_it_went_before() {
    let (mut s, t) = surround_session_with_sine(60.0, 512);
    let bus = s.add_bus("Sub", ChannelFormat::Surround51);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Surround51, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(t).unwrap().mixer.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() });
    s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
    let mut moved = s.clone();
    moved.track_mut(t).unwrap().mixer.output = Route::Bus(bus);
    let lfe_after = |then: &Session| {
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut out = vec![vec![0.0f32; 512]; 6];
        eng.render(&s, 0, 512, &mut out);
        assert!(out[3].iter().any(|x| x.abs() > 0.05), "the track reaches the LFE");
        // The clip has ended: nothing new goes out.
        out.iter_mut().for_each(|c| c.fill(0.0));
        eng.render(then, 512, 512, &mut out);
        out[3].iter().fold(0.0f32, |a, x| a.max(x.abs()))
    };
    assert!(lfe_after(&s) > 0.001, "left where it is, the low-pass rings out in the main mix");
    assert_eq!(lfe_after(&moved), 0.0, "the bus was sent nothing");
}

/// Live input heard through the low-pass is not rung out after rendering paused
/// ([`MixEngine::forget_live_input`]): monitoring that starts again begins from silence.
#[test]
fn the_lfe_low_pass_forgets_live_input_when_rendering_pauses() {
    let mut s = Session::default();
    s.edit.click = false;
    s.outputs[0].format = ChannelFormat::Surround51;
    let armed = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let tr = s.track_mut(armed).unwrap();
    tr.mixer.record_arm = true;
    tr.mixer.input = Route::Hardware("In 1".into());
    tr.mixer.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() });
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
    let lfe_after_pause = |forget: bool| {
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.monitor_only = true;
        let mut out = vec![vec![0.0f32; 512]; 6];
        eng.input = vec![vec![0.25; 512]];
        eng.render(&s, 0, 512, &mut out);
        assert!(out[3].iter().any(|x| x.abs() > 0.05), "the input reaches the LFE");
        if forget {
            eng.forget_live_input();
        }
        eng.input = vec![vec![0.0; 512]];
        eng.render(&s, 0, 512, &mut out);
        out[3].iter().fold(0.0f32, |a, x| a.max(x.abs()))
    };
    assert!(lfe_after_pause(false) > 0.001, "still rendering, the low-pass rings out");
    assert_eq!(lfe_after_pause(true), 0.0, "after a pause it starts from silence");
}

/// A 5.1 track's own LFE channel goes to the LFE one for one: it is not a panner send, so the
/// low-pass leaves it alone.
#[test]
fn the_lfe_low_pass_leaves_a_surround_tracks_own_lfe_channel_alone() {
    let mut s = Session::default();
    s.outputs[0].format = ChannelFormat::Surround51;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Surround51, None);
    let tone: Vec<f32> = (0..9_600).map(|i| 0.5 * (std::f32::consts::TAU * 1_000.0 * i as f32 / 48_000.0).sin()).collect();
    let mut channels = vec![vec![0.0f32; 9_600]; 6];
    channels[3] = tone;
    s.pool.insert(SourceId(1312), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "lfe", SourceId(1312), 0, 0, 9_600));
    let open = render_range(&s, Range::new(0, 9_600), 512);
    s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
    let filtered = render_range(&s, Range::new(0, 9_600), 512);
    assert!(settled_rms(&open[3]) > 0.3);
    assert_eq!(filtered, open);
}

/// The live loudness of a main mix in `fmt` with a 1 kHz tone on the one channel `at` picks.
fn loudness_of_one_channel(fmt: ChannelFormat, at: impl Fn(&Speaker) -> bool) -> Loudness {
    let ch = fmt.speakers().iter().position(at).unwrap();
    let mut s = Session::default();
    s.outputs[0].format = fmt;
    let t = s.add_track(TrackKind::Audio, fmt, None);
    let tone: Vec<f32> = (0..48_000).map(|i| 0.25 * (std::f32::consts::TAU * 1_000.0 * i as f32 / 48_000.0).sin()).collect();
    let mut channels = vec![vec![0.0f32; 48_000]; fmt.channels()];
    channels[ch] = tone;
    s.pool.insert(SourceId(1633), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(1633), 0, 0, 48_000));
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.measure_loudness(true);
    let mut out = vec![vec![0.0f32; 512]; fmt.channels()];
    let mut pos = 0;
    while pos < 48_000 {
        eng.render(&s, pos, 512, &mut out);
        pos += 512;
    }
    eng.main_loudness
}

/// BS.1770 leaves the LFE out of programme loudness in every format that has one, not only in
/// 5.1: a tone on the LFE alone measures as no loudness, while its true peak is still read.
#[test]
fn the_lfe_is_left_out_of_loudness_in_every_surround_format() {
    for fmt in [ChannelFormat::Surround51, ChannelFormat::Surround71, ChannelFormat::Atmos712, ChannelFormat::Atmos514] {
        let lfe = loudness_of_one_channel(fmt, |sp| sp.is_lfe());
        assert_eq!(lfe.integrated_lufs, soundcraft_dsp::MIN_DB, "{fmt:?}: {lfe:?}");
        assert_eq!(lfe.momentary_lufs, soundcraft_dsp::MIN_DB, "{fmt:?}: {lfe:?}");
        assert!(lfe.true_peak_db > -13.0, "{fmt:?}: {lfe:?}");
        let centre = loudness_of_one_channel(fmt, |sp| *sp == Speaker::C);
        assert!(centre.integrated_lufs > -20.0, "{fmt:?}: {centre:?}");
    }
}

/// The +1.5 dB of BS.1770 goes to speakers at the sides (60 to 120 degrees, ear height): in 7.1
/// the side surrounds, not the rear ones or a height speaker.
#[test]
fn side_surrounds_weigh_more_in_loudness_and_rear_and_height_speakers_do_not() {
    let front = loudness_of_one_channel(ChannelFormat::Surround71, |sp| *sp == Speaker::L).integrated_lufs;
    let side = loudness_of_one_channel(ChannelFormat::Surround71, |sp| *sp == Speaker::Lss).integrated_lufs;
    let rear = loudness_of_one_channel(ChannelFormat::Surround71, |sp| *sp == Speaker::Lrs).integrated_lufs;
    let top = loudness_of_one_channel(ChannelFormat::Atmos712, |sp| sp.elevation() >= 30.0).integrated_lufs;
    assert!((side - front - 1.49).abs() < 0.05, "side {side} front {front}");
    assert!((rear - front).abs() < 0.01, "rear {rear} front {front}");
    assert!((top - front).abs() < 0.01, "top {top} front {front}");
    assert_eq!(loudness_weight(Speaker::Ls), 1.41, "5.1's surrounds sit at 110 degrees");
}

struct MultiOut {
    inner: Box<dyn Plugin>,
    buses: Vec<soundcraft_dsp::OutputBus>,
    outs: Vec<Vec<Vec<f32>>>,
    active: Vec<bool>,
}
impl Plugin for MultiOut {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
        self.outs = self.buses.iter().map(|b| vec![vec![0.0; mb]; b.channels]).collect();
        self.active = vec![false; self.buses.len()];
        self.active[0] = true;
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for c in io.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x = 0.25);
        }
        for (b, outs) in self.outs.iter_mut().enumerate() {
            let v = if self.active.get(b).copied().unwrap_or(false) { 0.5 } else { 0.0 };
            for c in outs.iter_mut() {
                c.iter_mut().take(frames).for_each(|x| *x = v);
            }
        }
    }
    fn output_buses(&self) -> &[soundcraft_dsp::OutputBus] {
        &self.buses
    }
    fn set_output_bus_active(&mut self, bus: usize, on: bool) {
        if let Some(a) = self.active.get_mut(bus) {
            *a = on;
        }
    }
    fn tap_output(&self, bus: usize, dst: &mut [Vec<f32>], frames: usize) {
        for (c, src) in self.outs.get(bus).into_iter().flatten().enumerate() {
            if let Some(d) = dst.get_mut(c) {
                for (d, s) in d.iter_mut().zip(src.iter()).take(frames) {
                    *d = *s;
                }
            }
        }
    }
}

#[test]
fn an_aux_reads_an_instruments_routed_auxiliary_output() {
    // #1549: a multi-out instrument's routed bus reaches the aux track that picked it as
    // its input — the incumbent's plugin-output routing for drum samplers etc.
    let mut s = Session::default();
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(inst).unwrap().instrument = Some(Insert::new("clap:test.multiout"));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Instrument { track: inst, bus: 1 };
    // Adopted instances arrive prepared by their host (the mix engine does not call
    // `prepare` on adoption), so prepare the fake here like the real hosts do.
    let mut plugin = MultiOut {
        inner: soundcraft_dsp::create("gain").unwrap(),
        buses: vec![soundcraft_dsp::OutputBus { name: "Main".into(), channels: 2 }, soundcraft_dsp::OutputBus { name: "Kick".into(), channels: 2 }],
        outs: Vec::new(),
        active: Vec::new(),
    };
    plugin.prepare(48_000.0, 512, 2);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance {
        track: inst,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.multiout".into(),
        ch: 2,
        plugin: Box::new(plugin),
        values: Default::default(),
    }]);
    // From the first block on: a bounce starts there.
    for pos in [0, 512] {
        let main_plus_aux = render_block(&mut eng, &s, pos);
        assert!((main_plus_aux - 0.75).abs() < 1e-6, "main (0.25) + tapped bus (0.5) at {pos}: got {main_plus_aux}");
    }
    // Preparing the plugins again for a bounce switches the output off: it comes back on in time.
    eng.reset_and_reprepare();
    let main_plus_aux = render_block(&mut eng, &s, 0);
    assert!((main_plus_aux - 0.75).abs() < 1e-6, "after preparing again: got {main_plus_aux}");
}

#[test]
fn an_unrouted_auxiliary_output_renders_nothing_on_the_aux() {
    // The route name must match the bus index: an aux pointing at bus 2 hears only what
    // bus 2 renders (silence until routed), not the instrument's other outs.
    let mut s = Session::default();
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(inst).unwrap().instrument = Some(Insert::new("clap:test.multiout"));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Instrument { track: inst, bus: 7 };
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance {
        track: inst,
        slot: INSTRUMENT_SLOT,
        id: "clap:test.multiout".into(),
        ch: 2,
        plugin: {
            let mut p = MultiOut {
                inner: soundcraft_dsp::create("gain").unwrap(),
                buses: vec![
                    soundcraft_dsp::OutputBus { name: "Main".into(), channels: 2 },
                    soundcraft_dsp::OutputBus { name: "Kick".into(), channels: 2 },
                ],
                outs: Vec::new(),
                active: Vec::new(),
            };
            p.prepare(48_000.0, 512, 2);
            Box::new(p)
        },
        values: Default::default(),
    }]);
    assert_eq!(render_block(&mut eng, &s, 0), 0.25, "only the instrument's main out should sound");
    assert_eq!(render_block(&mut eng, &s, 512), 0.25, "bus 7 does not exist: the aux stays silent");
}

#[test]
fn switching_a_delayed_front_pair_to_surround_preserves_all_speakers() {
    let (mut session, id) = surround_session_with_sine(811., 2048);
    let late = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.);
    session.track_mut(late).unwrap().mixer.inserts[0] = Some(comp);
    let mut mix = MixEngine::new(48000., 64);
    mix.set_path_pdc_controlled();
    let mut reference = MixEngine::new(48000., 64);
    let mut expected = vec![vec![0.; 240]; 6];
    let mut spare = None;
    for pos in (0..1536).step_by(64) {
        session.track_mut(id).unwrap().mixer.surround =
            (320..576).contains(&pos).then_some(SurroundPan { x: 1., y: -1., lfe_db: -6., ..SurroundPan::default() });
        let mut out = vec![vec![0.; 64]; 6];
        session.edit.delay_compensation = false;
        reference.render(&session, pos as i64, 64, &mut out);
        for (stream, frame) in expected.iter_mut().zip(&out) {
            stream.extend_from_slice(frame);
        }
        session.edit.delay_compensation = true;
        if pos % 192 == 0 {
            let path = PreparedPathPdc::prepare_reusing(&session, 64, spare.take());
            spare = mix.replace_path_pdc(path);
        }
        mix.render(&session, pos as i64, 64, &mut out);
        assert_eq!(mix.latency, 240);
        for (stream, frame) in expected.iter().zip(&out) {
            assert_eq!(&stream[pos..pos + 64], frame, "block at {pos}");
        }
    }
    assert!(expected[2..].iter().flatten().any(|x| x.abs() > 0.01));
    assert!(expected[2..].iter().all(|ch| ch[816..].iter().all(|&x| x == 0.)));
}

/// What feeds a frozen return is in its render: a plugin there that drops out later isn't missing from the mix. One
/// that is heard on its own way too is.
#[test]
fn a_plugin_that_only_feeds_a_frozen_return_is_not_missed() {
    let mut s = synth_session(-6.0);
    let synth = s.tracks[0].id;
    s.track_mut(synth).unwrap().instrument = Some(Insert::new("clap:test.nan"));
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    s.track_mut(synth).unwrap().mixer.output = Route::Bus(bus);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let failed = |s: &Session| {
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        eng.adopt(nan(synth, INSTRUMENT_SLOT, 2));
        render_block(&mut eng, s, 0);
        render_block(&mut eng, s, 512);
        eng.failed_plugins(s, None, Range::new(0, 1024))
    };
    let missed = [(synth, INSTRUMENT_SLOT)];
    assert_eq!(failed(&s), missed, "the return plays live");
    let audio = SourceId(1_000);
    s.pool.insert(
        audio,
        std::sync::Arc::new(soundcraft_model::SourceAudio::new(craft_audio::AudioBuffer {
            sample_rate: 48_000,
            channels: vec![vec![0.25; 4_096]; 2],
        })),
    );
    freeze::set_frozen_source(&mut s, aux, Some(audio));
    assert_eq!(failed(&s), [], "its render has the synth");
    s.track_mut(synth).unwrap().mixer.output = Route::Main;
    s.track_mut(synth).unwrap().mixer.sends[0] =
        Some(soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Bus(bus)) });
    assert_eq!(failed(&s), missed, "it plays into the main mix itself");
}

/// A plugin that left the session's value by itself (its own window) gets it again when asked, and
/// only that value: resending others can disturb what sounds.
#[test]
fn a_value_is_sent_again_on_request_only() {
    #[derive(Clone, Default)]
    struct Sets(Arc<std::sync::Mutex<Vec<String>>>);
    impl Plugin for Sets {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            soundcraft_dsp::plugin_info("gain").unwrap()
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, id: &str, _: f32) -> bool {
            self.0.lock().unwrap().push(id.to_string());
            true
        }
        fn param(&self, _: &str) -> Option<f32> {
            None
        }
        fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
    }
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut ins = Insert::new("clap:test.sets");
    ins.params.extend([("a".to_string(), 1.0), ("b".to_string(), 2.0)]);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    let sets = Sets::default();
    let mut eng = MixEngine::new(48_000.0, 256);
    eng.set_external_instances(true);
    eng.adopt(vec![PreparedInstance { track: t, slot: 0, id: "clap:test.sets".into(), ch: 1, plugin: Box::new(sets.clone()), values: None }]);
    let mut out = vec![vec![0.0; 256]; 2];
    eng.render(&s, 0, 256, &mut out);
    sets.0.lock().unwrap().clear();
    eng.render(&s, 256, 256, &mut out);
    assert!(sets.0.lock().unwrap().is_empty());
    eng.resend_param(&s, t, 0, "b");
    eng.render(&s, 512, 256, &mut out);
    assert_eq!(*sets.0.lock().unwrap(), ["b"]);
}

/// The bytes of another plugin's state can look like the two parts of a VST3 state.
#[test]
fn only_the_state_of_a_vst3_plugin_has_a_part_that_is_not_compared() {
    let state = |view: u8| [&b"SCV3"[..], &[1, 0, 0, 0, b's', 1, 0, 0, 0, view]].concat();
    let same = |id: &str| same_settings(id, &state(1), &state(2));
    assert!(same("vst3:00000000000000000000000000000001"));
    assert!(!same("clap:a.synth") && !same("au:aumu:syn1:test"));
}

/// A hosted gain that glides to a new value. Its state is the value it was last given. With `relayed`
/// a new value only reaches the sound through the main thread.
struct Glider {
    inner: Box<dyn Plugin>,
    relayed: bool,
    given: f32,
    target: f32,
    now: f32,
}

impl Plugin for Glider {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, v: f32) -> bool {
        self.given = v;
        if !self.relayed {
            self.target = v;
        }
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(self.given)
    }
    fn idle(&mut self) {
        self.target = self.given;
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for i in 0..frames {
            self.now += (self.target - self.now) * 0.005;
            for c in io.iter_mut() {
                c[i] *= self.now;
            }
        }
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(self.given.to_le_bytes().to_vec())
    }
    fn load_state(&mut self, d: &[u8]) -> bool {
        self.given = f32::from_le_bytes(d.try_into().unwrap());
        self.target = self.given;
        self.now = self.given;
        true
    }
}

#[test]
fn a_bounce_starts_the_same_wherever_playback_left_a_knob() {
    const START: i64 = 4_800;
    let lane = |points: &[(i64, f32)]| {
        let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: 1, param: "gain".into() });
        points.iter().for_each(|&(at, v)| lane.set_point(at, v));
        Some(lane)
    };
    for (id, relayed) in [("clap:test.glider", false), ("clap:test.relayed-glider", true)] {
        instances::register_test_plugin(id, move || {
            Box::new(Glider { inner: soundcraft_dsp::create("gain").unwrap(), relayed, given: 1.0, target: 1.0, now: 1.0 })
        });
        // A lane that moves, one that jumps where the bounce starts, and a knob without a lane.
        for lane in [lane(&[(0, 0.35), (24_000, 0.65)]), lane(&[(0, 0.9), (START - 1, 0.9), (START, 0.35)]), None] {
            let (mut s, t) = session_with_dc(0.5, 24_000);
            let track = s.track_mut(t).unwrap();
            // Something before it that makes the sound late.
            track.mixer.inserts[0] = Some(Insert::new("maximizer"));
            let stored = lane.is_none();
            track.automation.extend(lane);
            // The knob's place in the saved state: where the bounce wants it, and where two stops left it.
            let [there, high, low] = [0.35f32, 0.65, 0.1].map(|knob| {
                let mut ins = Insert::new(id);
                ins.set_state_bytes(&knob.to_le_bytes());
                if stored {
                    ins.params.insert("gain".into(), 0.35);
                }
                s.track_mut(t).unwrap().mixer.inserts[1] = Some(ins);
                render_range(&s, Range::new(START, 24_000), 512)
            });
            let peak = there[0].iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak > 0.05, "{id} plays: {peak}");
            for other in [&high, &low] {
                let apart = there[0].iter().zip(&other[0]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
                assert!(apart < peak * 1e-3, "{id}, stored {stored}: {apart} apart at a peak of {peak}");
            }
        }
        instances::unregister_test_plugin(id);
    }
}

/// At a jump right where the bounce starts, the glide doesn't start from the value before the jump.
#[test]
fn a_bounce_that_starts_at_a_jump_starts_with_the_new_value() {
    const ID: &str = "clap:test.jump-glider";
    instances::register_test_plugin(ID, || {
        Box::new(Glider { inner: soundcraft_dsp::create("gain").unwrap(), relayed: false, given: 1.0, target: 1.0, now: 1.0 })
    });
    let (mut s, t) = session_with_dc(0.5, 24_000);
    let track = s.track_mut(t).unwrap();
    track.mixer.inserts[0] = Some(Insert::new("maximizer"));
    track.mixer.inserts[1] = Some(Insert::new(ID));
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: 1, param: "gain".into() });
    [(0, 0.9), (4_799, 0.9), (4_800, 0.35)].into_iter().for_each(|(at, v)| lane.set_point(at, v));
    track.automation.push(lane);
    let mut render = RangeRender::new(&s, None, Range::new(4_800, 24_000), 512);
    render.next_block(&s).unwrap();
    let latency = render.engine().latency;
    let out = render_range(&s, Range::new(4_800, 24_000), 512);
    instances::unregister_test_plugin(ID);
    assert!(latency > 0, "nothing makes the sound late");
    let (first, last) = (out[0][0], out[0][19_000]);
    assert!((first - last).abs() < last.abs() * 1e-2, "starts at {first}, stays at {last}");
}

/// A freeze starts the same wherever playback left a knob, as a bounce does: also with the knob on a track that
/// feeds the frozen one.
#[test]
fn a_freeze_starts_the_same_wherever_playback_left_a_knob() {
    const ID: &str = "clap:test.freeze-glider";
    instances::register_test_plugin(ID, || {
        Box::new(Glider { inner: soundcraft_dsp::create("gain").unwrap(), relayed: false, given: 1.0, target: 1.0, now: 1.0 })
    });
    for on_feeder in [false, true] {
        let [there, high] = [0.35f32, 0.9].map(|knob| {
            let (mut s, t) = session_with_dc(0.5, 24_000);
            let mut ins = Insert::new(ID);
            ins.set_state_bytes(&knob.to_le_bytes());
            ins.params.insert("gain".into(), 0.35);
            s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
            let frozen = if on_feeder {
                let bus = s.add_bus("Verb", ChannelFormat::Stereo);
                s.track_mut(t).unwrap().mixer.output = Route::Bus(bus);
                let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
                s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
                aux
            } else {
                t
            };
            crate::FreezeRender::new(&s, frozen).unwrap().step(|| true).unwrap().unwrap()
        });
        let peak = there[0].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.05, "it plays: {peak}");
        let apart = there[0].iter().zip(&high[0]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(apart < peak * 1e-3, "on a feeder {on_feeder}: {apart} apart at a peak of {peak}");
    }
    instances::unregister_test_plugin(ID);
}

/// A hosted plugin that takes a knob change only on the thread that made it, as plugins do that
/// pass one they get on another thread on to a message loop. Its level is the knob, and as an
/// instrument also the last controller. Its latency shows once it ran, so a bounce starts it over.
struct KnobsOnMainThread {
    inner: Box<dyn Plugin>,
    made_on: std::thread::ThreadId,
    level: f32,
    next: f32,
    ran: bool,
    latency: usize,
}

impl Plugin for KnobsOnMainThread {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        self.level = 1.0;
    }
    fn latency(&self) -> usize {
        self.latency
    }
    fn idle(&mut self) {
        self.latency = usize::from(self.ran);
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, v: f32) -> bool {
        self.next = v;
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(self.next)
    }
    fn midi(&mut self, _: usize, msg: [u8; 3]) {
        self.next = f32::from(msg[2]) / 127.0;
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.ran = true;
        if std::thread::current().id() == self.made_on {
            self.level = self.next;
        }
        for x in io.iter_mut().flat_map(|c| c.iter_mut().take(frames)) {
            *x = (*x + 0.1) * self.level;
        }
    }
}

/// The bounce of `s`, which must stay the same with seven more tracks.
fn bounce_with_more_tracks(mut s: Session) -> Vec<Vec<f32>> {
    const ID: &str = "clap:test.knobs-on-main-thread";
    instances::register_test_plugin(ID, || {
        let inner = soundcraft_dsp::create("gain").unwrap();
        Box::new(KnobsOnMainThread { inner, made_on: std::thread::current().id(), level: 1.0, next: 1.0, ran: false, latency: 0 })
    });
    let bounce = |s: &Session| render_range(s, Range::new(0, 4096), 256);
    let alone = bounce(&s);
    for _ in 0..7 {
        s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    }
    assert!(bounce(&s) == alone, "seven empty tracks change nothing");
    instances::unregister_test_plugin(ID);
    alone
}

#[test]
fn a_bounce_moves_hosted_knobs_however_many_tracks_there_are() {
    let knob = soundcraft_dsp::create("gain").unwrap().info().params[0].id;
    let plain = || {
        let (mut s, t) = session_with_dc(0.5, 4096);
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.knobs-on-main-thread"));
        (s, t)
    };
    let untouched = bounce_with_more_tracks(plain().0);

    let (mut s, t) = plain();
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: 0, param: knob.into() });
    lane.set_point(0, 1.0);
    lane.set_point(4095, 0.0);
    s.track_mut(t).unwrap().automation.push(lane);
    let moved = bounce_with_more_tracks(s);
    assert_ne!(moved[0][100], moved[0][4000], "the lane is heard");

    let (mut s, t) = plain();
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert(knob.into(), 0.25);
    assert_ne!(bounce_with_more_tracks(s)[0][4000], untouched[0][4000], "the stored knob is heard");
}

/// Freezing is an offline render too, also of a return that many tracks play into.
#[test]
fn a_freeze_moves_hosted_knobs_however_many_tracks_there_are() {
    const ID: &str = "clap:test.knobs-frozen";
    instances::register_test_plugin(ID, || {
        let inner = soundcraft_dsp::create("gain").unwrap();
        Box::new(KnobsOnMainThread { inner, made_on: std::thread::current().id(), level: 1.0, next: 1.0, ran: false, latency: 0 })
    });
    let knob = soundcraft_dsp::create("gain").unwrap().info().params[0].id;
    let (mut s, t) = session_with_dc(0.5, 4096);
    let bus = s.add_bus("Group", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: 0, param: knob.into() });
    lane.set_point(0, 1.0);
    lane.set_point(4095, 0.0);
    let track = s.track_mut(t).unwrap();
    track.mixer.inserts[0] = Some(Insert::new(ID));
    track.mixer.output = Route::Bus(bus);
    track.automation.push(lane);
    let freeze = |s: &Session| freeze::FreezeRender::new(s, aux).unwrap().step(|| true).unwrap().unwrap();
    let alone = freeze(&s);
    assert_ne!(alone[0][100], alone[0][4000], "the lane is heard");
    for _ in 0..7 {
        let more = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(more).unwrap().mixer.output = Route::Bus(bus);
    }
    assert!(freeze(&s) == alone, "seven empty tracks change nothing");
    instances::unregister_test_plugin(ID);
}

#[test]
fn a_bounce_sends_a_hosted_instrument_its_controllers_however_many_tracks_there_are() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.knobs-on-main-thread"));
    let id = s.new_clip_id();
    let ctrls = [(0, 100), (40, 20)].map(|(tick, value)| soundcraft_midi::CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(1), value }).to_vec();
    let clip = Clip::midi(id, "wheel", 0, 4096, soundcraft_midi::Sequence { ctrls, ..Default::default() });
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
    let out = bounce_with_more_tracks(s);
    assert_ne!(out[0][100], out[0][4000], "the wheel is heard");
}

/// A clip plays through its EQ and a compressor with Lookahead while the two other clips of its track lose their
/// effects within a block. It goes on as if nothing was edited.
#[test]
fn edits_of_other_clips_effects_leave_a_running_lookahead_alone() {
    let mut s = Session::default();
    let noise = (0..30_000_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 16) as f32 / 65_536.0 - 0.5).collect();
    s.pool.insert(SourceId(906), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![noise] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    for at in [0, 100_000, 200_000] {
        let clip = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "x", SourceId(906), 0, at, 30_000));
        for (param, value) in [("eq.low_mid_gain", 9.0), ("comp.threshold", -40.0), ("comp.lookahead", 5.0)] {
            s.edit.values.insert(format!("clip_fx.{}.{param}", clip.0), value);
        }
    }
    let [plain, edited] = [false, true].map(|with_edits| {
        let mut s = s.clone();
        let mut eng = MixEngine::new(48_000.0, 512);
        eng.set_external_instances(true);
        let (mut maker, mut heard) = (PartsMaker::default(), Vec::new());
        for block in 0..40 {
            for edit in 0..3 {
                if with_edits && block == 20 && edit > 0 {
                    let other = format!("clip_fx.{}.", s.tracks[0].clips()[edit].id.0);
                    s.edit.values.retain(|k, _| !k.starts_with(&other));
                }
                if let Some((parts, now)) = maker.parts(&s, 48_000.0, 512, &[], &[]) {
                    assert!(eng.offer(parts).is_none());
                    maker = now;
                }
            }
            let mut out = vec![vec![0.0; 512]; 2];
            eng.render(&s, block * 512, 512, &mut out);
            eng.take_offered(&mut offers());
            heard.extend_from_slice(&out[0]);
        }
        heard
    });
    assert!(plain[10_240..].iter().any(|x| *x != 0.0));
    assert!(edited == plain, "the clip that plays sounds different after the edits");
}

/// A track is deleted and comes back without the EQ of its clip, both within a block. An EQ the clip gets later starts
/// afresh, not with what the old one held.
#[test]
fn a_track_back_within_a_block_without_clip_effects_holds_none() {
    let mut s = Session::default();
    s.pool.insert(SourceId(906), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let clip = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "x", SourceId(906), 0, 0, 48_000));
    let (without_eq, mut without_track) = (s.clone(), s.clone());
    without_track.tracks.clear();
    s.edit.values.insert(format!("clip_fx.{}.eq.output_gain", clip.0), -20.0);
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let mut maker = PartsMaker::default();
    let mut out = vec![vec![0.0; 512]; 2];
    for (block, sent) in [&[&s][..], &[&without_track, &without_eq]].into_iter().enumerate() {
        for s in sent {
            let (parts, now) = maker.parts(s, 48_000.0, 512, &[], &[]).unwrap();
            assert!(eng.offer(parts).is_none());
            maker = now;
        }
        eng.render(sent[sent.len() - 1], block as i64 * 512, 512, &mut out);
        eng.take_offered(&mut offers());
        assert_eq!(eng.strips[&t].clip_fx.len(), 1 - block);
    }
}

/// The Master's strip shows how much its dynamics turn the mix down, as a track's does.
#[test]
fn the_master_meter_shows_the_gain_reduction_of_its_inserts() {
    let (mut s, t) = session_with_dc(0.9, 48_000);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    let mut compressor = Insert::new("compressor");
    compressor.params.insert("threshold".into(), -40.0);
    compressor.params.insert("ratio".into(), 10.0);
    let mut shown = |on: TrackId, bypass: bool| {
        for id in [t, master] {
            s.track_mut(id).unwrap().mixer.inserts[1] = (id == on).then(|| Insert { bypass, ..compressor.clone() });
        }
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut out = vec![vec![0.0f32; 512]; 2];
        for block in 0..20 {
            eng.render(&s, block * 512, 512, &mut out);
        }
        eng.meters[&on].gain_reduction_db
    };
    let track = shown(t, false);
    assert!(track > 10.0, "the compressor works hard: {track}");
    // The Master hears the track 3 dB lower in each channel.
    assert!((shown(master, false) - track).abs() < 4.0);
    assert_eq!(shown(master, true), 0.0, "bypassed");
}

/// The one that turns down less comes second, so it can't be mistaken for the strip's own reading.
#[test]
fn each_insert_shows_its_own_gain_reduction() {
    let (mut s, t) = session_with_dc(0.9, 48_000);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    let compressor = |threshold: f32| {
        let mut ins = Insert::new("compressor");
        ins.params.insert("threshold".into(), threshold);
        ins.params.insert("ratio".into(), 2.0);
        ins
    };
    for on in [t, master] {
        for id in [t, master] {
            let inserts = &mut s.track_mut(id).unwrap().mixer.inserts;
            (inserts[1], inserts[3]) = if id == on { (Some(compressor(-40.0)), Some(compressor(-24.0))) } else { (None, None) };
        }
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut shown = |s: &Session| {
            for block in 0..40 {
                eng.render(s, block * 512, 512, &mut out);
            }
            (eng.meters[&on].gain_reduction_db, eng.meters[&on].insert_gain_reduction_db)
        };
        let (strip, each) = shown(&s);
        assert!(each[1] > each[3] + 1.0 && each[3] > 1.0, "{each:?}");
        assert_eq!(strip, each[1], "the strip shows its first");
        assert!(each.iter().enumerate().all(|(slot, db)| matches!(slot, 1 | 3) || *db == 0.0), "{each:?}");

        s.track_mut(on).unwrap().mixer.inserts[1].as_mut().unwrap().bypass = true;
        let (strip, each) = shown(&s);
        assert!(each[1] == 0.0 && each[3] > 1.0, "the first is bypassed: {each:?}");
        assert_eq!(strip, each[3]);
    }
}

/// A gate that opens and shuts again within one block says both, also where automation has it play the block in steps.
#[test]
fn a_gate_that_opens_within_one_block_says_so() {
    for automated in [false, true] {
        let (mut s, t) = session_with_dc(0.5, 480);
        let track = s.track_mut(t).unwrap();
        track.playlist_mut().unwrap().clips[0].start = 33_500;
        let mut gate = Insert::new("expander_gate");
        gate.params.extend([("hold".to_owned(), 0.0), ("release".to_owned(), 20.0)]);
        track.mixer.inserts[0] = Some(gate);
        if automated {
            let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Plugin { slot: 0, param: "threshold".into() });
            lane.points = [(0, -40.0), (96_000, -30.0)].map(|(at, value)| soundcraft_model::AutomationPoint { at, value }).to_vec();
            track.automation.push(lane);
        }
        let mut eng = MixEngine::new(48_000.0, 4096);
        let mut out = vec![vec![0.0f32; 4096]; 2];
        // The sound lies in the middle of the ninth block.
        let said: Vec<_> = (0..9)
            .map(|block| {
                eng.render(&s, block * 4096, 4096, &mut out);
                (eng.meters[&t].insert_gain_reduction_db[0], eng.meters[&t].insert_least_reduction_db.unwrap()[0])
            })
            .collect();
        assert!(said[7].0 > 60.0 && said[7].1 > 60.0, "automated {automated}, shut: {:?}", said[7]);
        assert!(said[8].0 > 60.0 && said[8].1 < 1.0, "automated {automated}, opened: {:?}", said[8]);
    }
}

/// Only a watched insert is measured, and watching it changes no sample.
#[test]
fn a_watched_insert_shows_the_level_before_and_after_it() {
    let (mut s, t) = session_with_dc(0.02, 48_000);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    for id in [t, master] {
        for slot in [1, 3] {
            let mut makeup = Insert::new("compressor");
            makeup.params.insert("threshold".into(), 0.0);
            makeup.params.insert("makeup".into(), 6.0);
            s.track_mut(id).unwrap().mixer.inserts[slot] = Some(makeup);
        }
    }
    let play = |eng: &mut MixEngine, s: &Session| {
        let mut out = vec![vec![0.0f32; 512]; 2];
        (0..20).flat_map(|block| (eng.render(s, block * 512, 512, &mut out), out.concat()).1).collect::<Vec<f32>>()
    };
    let plain = play(&mut MixEngine::new(48_000.0, 512), &s);
    for on in [t, master] {
        let mut eng = MixEngine::new(48_000.0, 512);
        // The window can be open before playback has the track.
        eng.watch_inserts(on, 1 << 3);
        assert_eq!(play(&mut eng, &s), plain, "it sounds the same");
        let levels = eng.meters[&on].insert_levels;
        for (before, after) in levels[3].before.into_iter().zip(levels[3].after) {
            let gain = 20.0 * (after / before).log10();
            assert!(before > 0.0 && (gain - 6.0).abs() < 0.1, "{before} {after}");
        }
        let silent = InsertLevels::default();
        assert!(levels.iter().enumerate().all(|(slot, l)| slot == 3 || *l == silent), "{levels:?}");
        let other = if on == t { master } else { t };
        assert_eq!(eng.meters[&other].insert_levels, [silent; soundcraft_model::INSERT_SLOTS]);

        let mut wider = s.clone();
        wider.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        play(&mut eng, &wider);
        assert_ne!(eng.meters[&on].insert_levels[3], silent, "still watched after an edit");
        wider.track_mut(on).unwrap().mixer.inserts[3].as_mut().unwrap().bypass = true;
        play(&mut eng, &wider);
        let passed = eng.meters[&on].insert_levels[3];
        assert!(passed.before[0] > 0.0 && passed.before == passed.after, "bypassed, the sound goes past it: {passed:?}");
        eng.watch_inserts(on, 1 << 1);
        play(&mut eng, &wider);
        assert_ne!(eng.meters[&on].insert_levels[1], silent, "another window");
        eng.watch_inserts(on, 0);
        play(&mut eng, &wider);
        assert_eq!(eng.meters[&on].insert_levels, [silent; soundcraft_model::INSERT_SLOTS], "closed");
    }
}

/// A limiter, gate or de-esser reads as much as it really takes off, beside another of its kind that does nothing, on
/// whichever channel the sound is.
#[test]
fn a_limiter_gate_and_de_esser_each_show_their_own_levels_and_gain_reduction() {
    // The plugin, the level and pitch it hears, how it is set to work and to rest, and its gain apart from the reduction.
    type Case = (&'static str, f32, f32, &'static [(&'static str, f32)], &'static [(&'static str, f32)], f32);
    let cases: [Case; 3] = [
        ("maximizer", 0.5, 1_000.0, &[("threshold", -12.0), ("ceiling", -6.0)], &[("ceiling", 0.0)], 12.0),
        ("expander_gate", 0.01, 1_000.0, &[("threshold", -20.0), ("range", 15.0), ("release", 5.0)], &[("threshold", -80.0)], 0.0),
        ("de_esser", 0.5, 12_000.0, &[("threshold", -30.0), ("range", 9.0), ("freq", 3_000.0)], &[("threshold", 0.0)], 0.0),
    ];
    for (plugin, level, pitch, works, rests, drive) in cases {
        for (format, loud) in [(ChannelFormat::Mono, 0), (ChannelFormat::Stereo, 1), (ChannelFormat::Surround51, 4)] {
            let mut s = Session::default();
            let t = s.add_track(TrackKind::Audio, format, None);
            let tone: Vec<f32> = (0..48_000).map(|i| level * (std::f32::consts::TAU * pitch * i as f32 / 48_000.0).sin()).collect();
            let channels = (0..format.channels()).map(|c| if c == loud { tone.clone() } else { vec![0.0; tone.len()] }).collect();
            s.pool.insert(SourceId(901), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
            let id = s.new_clip_id();
            let track = s.track_mut(t).unwrap();
            track.playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(901), 0, 0, 48_000));
            for (slot, params) in [(1, rests), (2, works)] {
                let mut insert = Insert::new(plugin);
                insert.params.extend(params.iter().map(|(k, v)| ((*k).to_owned(), *v)));
                track.mixer.inserts[slot] = Some(insert);
            }
            let mut eng = MixEngine::new(48_000.0, 512);
            eng.watch_inserts(t, 0b110);
            let mut out = vec![vec![0.0f32; 512]; 2];
            for block in 0..60 {
                eng.render(&s, block * 512, 512, &mut out);
            }
            let m = &eng.meters[&t];
            let gain = |slot: usize| {
                let [before, after] = [m.insert_levels[slot].before, m.insert_levels[slot].after].map(|p| p[0].max(p[1]));
                20.0 * (after / before).log10()
            };
            let taken = m.insert_gain_reduction_db;
            assert!(taken[2] > 4.0 && (drive - taken[2] - gain(2)).abs() < 0.5, "{plugin}, {format:?}: {taken:?}, {}", gain(2));
            assert!(taken[1] < 1e-6 && gain(1).abs() < 0.1, "{plugin} at rest, {format:?}: {taken:?}, {}", gain(1));
        }
    }
}

#[test]
fn a_track_or_master_made_inactive_shows_no_level_and_no_gain_reduction() {
    let (mut s, track) = session_with_dc(0.9, 48_000);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0f32; 512]; 2];
    for on in [master, track] {
        let mut compressor = Insert::new("compressor");
        compressor.params.insert("threshold".into(), -40.0);
        compressor.params.insert("ratio".into(), 10.0);
        s.track_mut(on).unwrap().mixer.inserts[0] = Some(compressor);
        let mut shown = |s: &Session| {
            eng.render(s, 0, 512, &mut out);
            let m = &eng.meters[&on];
            [m.peak[0], m.gain_reduction_db, m.insert_gain_reduction_db[0]]
        };
        let playing = shown(&s);
        assert!(playing.iter().all(|v| *v > 0.0), "{playing:?}");
        s.track_mut(on).unwrap().inactive = true;
        assert_eq!(shown(&s), [0.0; 3]);
    }
}

/// A surround mix folded onto a stereo main device plays on that device's two outputs only, so a
/// path on the outputs of a further device doesn't wait for the master fader's inserts.
#[test]
fn a_path_on_a_further_device_does_not_wait_for_a_wider_main_mix() {
    let mut s = Session::default();
    s.outputs[0].format = ChannelFormat::Surround51;
    s.outputs.push(soundcraft_model::OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
    impulse_tracks(&mut s, 4096, 904, vec![Route::Hardware("Phones".into())]);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Surround51, None);
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(comp);
    let arrives = |main: usize| {
        let mut mix = MixEngine::new(48_000.0, 512);
        mix.set_hardware_channels(4);
        mix.set_main_device_outputs(main);
        let mut out = vec![vec![0.0f32; 512]; 6];
        let mut phones = Vec::new();
        for pos in (0..4096).step_by(512) {
            mix.render(&s, pos, 512, &mut out);
            phones.extend_from_slice(&mix.hardware_output()[2][..512]);
        }
        impulse_at(&phones)
    };
    assert_eq!(arrives(2), [1000]);
    assert!(arrives(0)[0] > 1000, "on one device the mix reaches those outputs too");
}

/// Playback stops within the few milliseconds before a clip with an EQ. When the clip plays next, its EQ is as after any
/// other Stop: there from the first sample.
#[test]
fn a_stop_just_before_a_clip_leaves_its_eq_ready() {
    let (mut s, t) = session_with_dc(0.5, 9600);
    s.edit.click = false;
    let clip = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0];
    clip.start = 900;
    let key = format!("clip_fx.{}.eq.output_gain", clip.id.0);
    s.edit.values.insert(key, -20.0);
    let heard = |stops: &[i64]| {
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut out = vec![vec![0.0; 512]; 2];
        for at in stops {
            eng.render(&s, *at, 512, &mut out);
            eng.reset();
        }
        eng.render(&s, 900, 512, &mut out);
        out
    };
    // Stopped once while the clip played, and once 388 samples before it.
    assert_eq!(heard(&[0])[0][0], heard(&[1024])[0][0]);
}

/// An input heard on a bus did not wait, but the aux there still reads its automation with the tracks that did.
#[test]
fn a_monitored_input_leaves_its_aux_automation_with_the_played_tracks() {
    for (way, returned) in [("send", false), ("output", false), ("output", true)] {
        let falls_at = |monitored: bool| {
            let mut s = Session::default();
            s.edit.click = false;
            s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 9000]] })));
            let [bus, other] = ["Verb", "Echo"].map(|name| s.add_bus(name, ChannelFormat::Mono));
            let [played, input, latent] = [(); 3].map(|()| s.add_track(TrackKind::Audio, ChannelFormat::Mono, None));
            let clip = Clip::audio(s.new_clip_id(), "dc", SourceId(900), 0, 0, 9000);
            s.track_mut(played).unwrap().playlist_mut().unwrap().clips.push(clip);
            for t in [played, input] {
                let mixer = &mut s.track_mut(t).unwrap().mixer;
                let send = |b| Some(soundcraft_model::SendSlot { level_db: 0.0, ..soundcraft_model::SendSlot::new(Route::Bus(b)) });
                mixer.output = if way == "output" { Route::Bus(bus) } else { Route::None };
                mixer.sends[0] = if way == "send" { send(bus) } else { None };
                mixer.sends[1] = if returned { send(other) } else { None };
            }
            s.track_mut(input).unwrap().mixer.input_monitor = monitored;
            s.track_mut(latent).unwrap().mixer.inserts[0] = Some(Insert::new("maximizer"));
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
            s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
            let points = [(4000, 0.0), (4001, -144.0)].map(|(at, value)| soundcraft_model::AutomationPoint { at, value });
            s.track_mut(aux).unwrap().lane_mut(&AutoParam::Volume).points = points.to_vec();
            if returned {
                let echo = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
                let mixer = &mut s.track_mut(echo).unwrap().mixer;
                (mixer.input, mixer.output) = (Route::Bus(other), Route::Bus(bus));
                mixer.inserts[0] = Some(Insert::new("maximizer"));
            }
            let mut eng = MixEngine::new(48_000.0, 512);
            eng.input = vec![vec![0.0; 512]];
            let mut heard = Vec::new();
            for b in 0..12 {
                let mut out = vec![vec![0.0f32; 512]; 2];
                eng.render(&s, b * 512, 512, &mut out);
                heard.extend_from_slice(&out[0]);
            }
            let start = heard.iter().position(|x| x.abs() > 0.1).unwrap();
            start + heard[start..].iter().position(|x| x.abs() < 0.1).unwrap()
        };
        assert_eq!(falls_at(true), falls_at(false), "{way}, another aux returns onto the bus: {returned}");
    }
}

/// A track rendered alone gets no plugins of the tracks it silences, and sounds as if they had none.
#[test]
fn a_track_rendered_alone_makes_no_plugins_of_the_others() {
    let mut s = synth_session(-6.0);
    let played = s.tracks[0].id;
    let range = Range::new(0, 24_000);
    let alone = render_track_pre_fader(&s, played, range, range.len()).audio;
    assert!(alone[0].iter().any(|v| v.abs() > 0.01));
    for kind in [TrackKind::Instrument, TrackKind::Aux, TrackKind::Master] {
        let t = s.add_track(kind, ChannelFormat::Stereo, None);
        let track = s.track_mut(t).unwrap();
        track.mixer.inserts[0] = Some(Insert::new("compressor"));
        track.instrument = (kind == TrackKind::Instrument).then(|| Insert::new("subtractive_synth"));
    }
    let mut render = PreFaderRender::new(&s, played, range, range.len());
    assert!(render.next_block().is_some());
    assert_eq!(render.plugin_count(), 1, "the played track's own instrument");
    assert_eq!(render_track_pre_fader(&s, played, range, range.len()).audio, alone);
}

/// Three stems on outputs of their own play together, whichever of them has a plugin that takes time.
#[test]
fn stems_on_outputs_of_their_own_stay_together() {
    for on_a_folder in [false, true] {
        let mut s = Session::default();
        for (name, first_channel) in [("Music", 2), ("Effects", 4)] {
            s.outputs.push(soundcraft_model::OutputPath { name: name.into(), first_channel, format: ChannelFormat::Mono });
        }
        let outputs = [Route::Main, Route::Hardware("Music".into()), Route::Hardware("Effects".into())];
        impulse_tracks(&mut s, 4096, 912, outputs.to_vec());
        let mut dialogue = s.tracks[0].id;
        if on_a_folder {
            let tracks: Vec<TrackId> = s.tracks.iter().map(|t| t.id).collect();
            for (i, (id, output)) in tracks.into_iter().zip(outputs).enumerate() {
                let bus = s.add_bus(&format!("Stem {i}"), ChannelFormat::Mono);
                s.track_mut(id).unwrap().mixer.output = Route::Bus(bus);
                let folder = s.add_track(TrackKind::Folder, ChannelFormat::Mono, None);
                let m = &mut s.track_mut(folder).unwrap().mixer;
                (m.input, m.output) = (Route::Bus(bus), output.clone());
                if output == Route::Main {
                    dialogue = folder;
                }
            }
        }
        s.track_mut(dialogue).unwrap().mixer.inserts[0] = Some(lookahead());
        let (main, physical) = render_device(&s, 4096, 6);
        let at = [&main, &physical[2], &physical[4]].map(|c| impulse_at(c));
        assert_eq!(at, [vec![1240], vec![1240], vec![1240]], "late plugin on a folder: {on_a_folder}");
    }
}

#[test]
fn named_outputs_report_take_latency_with_or_without_a_main_track() {
    for on_main in [true, false] {
        let mut s = Session::default();
        for (name, first_channel) in [("Music", 2), ("Effects", 4)] {
            s.outputs.push(soundcraft_model::OutputPath { name: name.into(), first_channel, format: ChannelFormat::Stereo });
        }
        let first = if on_main { Route::Main } else { Route::Hardware("Music".into()) };
        impulse_tracks(&mut s, 4096, 913, vec![first, Route::Hardware("Effects".into())]);
        s.tracks[0].mixer.inserts[0] = Some(lookahead());
        let mut mix = MixEngine::new(48_000.0, 512);
        mix.set_hardware_channels(6);
        let mut out = vec![vec![0.0; 512]; 2];
        let mut effects = Vec::new();
        for pos in (0..4096).step_by(512) {
            mix.clear_hardware_output(512);
            mix.render(&s, pos, 512, &mut out);
            effects.extend_from_slice(&mix.hardware_output()[4][..512]);
        }
        assert_eq!((impulse_at(&effects), mix.latency), (vec![1240], 240), "track on Main: {on_main}");
    }
}

/// What an instrument played its last sample from goes back with the parts: it isn't freed where the engine runs.
#[test]
fn a_replaced_sample_goes_back_with_the_parts() {
    use soundcraft_model::{Insert, SourceId};
    let mut s = Session::default();
    for id in [1, 2] {
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 480]] };
        s.pool.insert(SourceId(id), Arc::new(SourceAudio::new(audio)));
    }
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let mut mix = MixEngine::new(48_000.0, 512);
    mix.set_external_instances(true);
    let mut maker = PartsMaker::default();
    let mut old = None;
    for sample in [Some(1), Some(2), None, Some(1)] {
        let mut instrument = Insert::new("sampler");
        instrument.sample = sample.map(SourceId);
        s.track_mut(t).unwrap().instrument = Some(instrument);
        let (parts, now) = maker.parts(&s, 48_000.0, 512, &[], &[]).unwrap();
        maker = now;
        assert!(mix.offer(parts).is_none());
        mix.ensure_synced(&s);
        let gone = |old: &Option<std::sync::Weak<dyn SampleSource>>| old.as_ref().is_some_and(|o| o.upgrade().is_none());
        assert!(!gone(&old), "{sample:?}: the last one was freed by the engine");
        let mut back = offers();
        mix.take_offered(&mut back);
        drop(back);
        assert!(old.is_none() || gone(&old), "{sample:?}: the last one is freed with the parts");
        old = mix.strips.get(&t).unwrap().sample_source.as_ref().map(Arc::downgrade);
        assert_eq!(old.is_some(), sample.is_some());
    }
}

/// An aux that is made inactive takes its plugins out of the mix, so the mix no longer waits for them: it is heard as
/// in a session that was opened with the aux inactive. Made active again, it is waited for again.
#[test]
fn an_aux_made_inactive_no_longer_delays_the_mix() {
    let (mut s, _) = session_with_dc(0.5, 9_600);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let mut late = Insert::new("compressor");
    late.params.insert("lookahead".into(), 5.0);
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(late);
    // What the mix reports, and where its first sound is.
    let heard = |mixer: &mut MixEngine, s: &Session| {
        let mut out = vec![vec![0.0; 64]; 2];
        let mut left = Vec::new();
        for block in 0..40 {
            mixer.render(s, block * 64, 64, &mut out);
            left.extend_from_slice(&out[0]);
        }
        (mixer.latency, left.iter().position(|x| x.abs() > 0.01))
    };
    let mut mixer = MixEngine::new(48_000.0, 64);
    let active = heard(&mut mixer, &s);
    s.track_mut(aux).unwrap().inactive = true;
    let opened = heard(&mut MixEngine::new(48_000.0, 64), &s);
    assert!(active.0 > opened.0, "the plugin is waited for while its aux plays: {active:?}, {opened:?}");
    assert_eq!(heard(&mut mixer, &s), opened);
    s.track_mut(aux).unwrap().inactive = false;
    assert_eq!(heard(&mut mixer, &s).0, active.0);
}

#[test]
fn direct_monitoring_drops_the_previous_clips_delayed_output() {
    let (mut s, track) = session_with_dc(0.5, 512);
    s.edit.click = false;
    s.edit.set_flag("options.low_latency_monitoring", true);
    s.track_mut(track).unwrap().mixer.input = Route::Hardware("In 1".into());
    let late = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead());
    let mut mix = MixEngine::new(48_000., 512);
    mix.direct_monitor_available = true;
    mix.input = vec![vec![0.25; 512]];
    let mut out = vec![vec![0.; 512]; 2];
    mix.render(&s, 0, 512, &mut out);
    assert_eq!(mix.latency, 240);
    assert!(out[0][500] > 0.1);
    for block in 1..4 {
        s.track_mut(track).unwrap().mixer.input_monitor = block == 1;
        mix.render(&s, block * 512, 512, &mut out);
        assert!(out.iter().flatten().all(|x| x.abs() < 1e-6), "stale audio in block {block}");
    }
}
