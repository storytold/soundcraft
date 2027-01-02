//! Frozen tracks: a track's clips, instrument and inserts rendered once ([`FreezeRender`]) and
//! played back in their place, so its plugins stop using the processor. The fader, pan, mute and
//! sends stay live: the render is taken before them.
//!
//! The render starts at sample 0 of the timeline and is a source of the session. The model keeps
//! only [`Track::frozen`]; which source it is, and what delay is left in it, sit in the session's
//! named values ([`frozen_source`], [`set_frozen_late`]).

use super::clips::Key;
use super::offline::{RangeRender, Tap};
use super::send_automation::SignalAge;
use super::strip::{PluginSlot, Strip, strip_channels};
use super::{
    AutoParam, BusId, MAX_RENDER_SAMPLES, MixEngine, Range, Route, Samples, Session, SourceAudio, Track, TrackId, TrackKind, main_channels, reads_bus,
};
use soundcraft_model::{AutomationLane, Clip, SourceId};
use std::collections::HashSet;
use std::sync::Arc;

/// Block size of a freeze render.
const BLOCK: usize = 1024;
/// A freeze goes on after the track's last clip until this much of it was quiet, so a reverb's or a
/// delay's tail is kept.
const QUIET_SECS: f64 = 3.0;
/// Below this (-120 dBFS) a tail counts as quiet.
pub(crate) const QUIET: f32 = 1e-6;
/// Below this (-180 dBFS) the end of a render is left out.
pub(crate) const SILENT: f32 = 1e-9;
/// What still sounds this long after the session's last clip (a signal generator, say) goes on for
/// good: the render stops there.
pub const MAX_TAIL_SECS: f64 = 30.0;

fn source_key(track: TrackId) -> Option<Key> {
    Key::new(format_args!("freeze.{}.source", track.0))
}

/// The source `track` was rendered into, while it is frozen.
pub fn frozen_source(s: &Session, track: &Track) -> Option<SourceId> {
    let value = track.frozen.then(|| source_key(track.id)).flatten().and_then(|k| s.edit.values.get(k.as_str()).copied())?;
    (value.is_finite() && value >= 0.0).then_some(SourceId(value as u64))
}

fn late_key(track: TrackId) -> Option<Key> {
    Key::new(format_args!("freeze.{}.late", track.0))
}

/// Keeps how late the sound in the render of a frozen `track` is ([`FreezeRender::late`]): the fader,
/// pan, mute and sends follow the sound, as they do while the track plays live.
pub fn set_frozen_late(s: &mut Session, track: TrackId, late: Option<usize>) {
    let Some(key) = late_key(track) else { return };
    match late {
        Some(0) => s.edit.values.remove(key.as_str()),
        late => s.edit.values.insert(key.as_str().to_string(), late.map_or(-1.0, |n| n as f64)),
    };
}

/// How late the sound in the render of `track` is.
pub(crate) fn frozen_age(s: &Session, track: TrackId) -> SignalAge {
    match late_key(track).and_then(|k| s.edit.values.get(k.as_str()).copied()) {
        Some(late) if late < 0.0 => SignalAge::Mixed,
        late => SignalAge::Known(late.unwrap_or(0.0) as u64),
    }
}

/// Whether `track` is frozen and its render can play. One whose file is missing plays live.
pub fn has_render(s: &Session, track: &Track) -> bool {
    frozen_source(s, track).is_some_and(|id| s.pool.get(id).is_some())
}

/// Freezes `track` onto `source`, whose sound is on time until [`set_frozen_late`] says otherwise, or
/// unfreezes it (`None`). Returns the source it was frozen onto.
pub fn set_frozen_source(s: &mut Session, track: TrackId, source: Option<SourceId>) -> Option<SourceId> {
    let key = source_key(track)?;
    let old = s.track(track).and_then(|t| frozen_source(s, t));
    s.track_mut(track)?.frozen = source.is_some();
    set_frozen_late(s, track, Some(0));
    match source {
        Some(id) => s.edit.values.insert(key.as_str().to_string(), id.0 as f64),
        None => s.edit.values.remove(key.as_str()),
    };
    old
}

/// Whether tracks like this one can be frozen: a MIDI track makes sound only with an instrument, a
/// VCA and a video track make none, and a master fader has the whole mix to play.
pub fn can_freeze(t: &Track) -> bool {
    match t.kind {
        TrackKind::Audio | TrackKind::Instrument | TrackKind::Aux | TrackKind::Folder => true,
        TrackKind::Midi => t.instrument.is_some(),
        _ => false,
    }
}

/// The audio a strip of `ch` channels plays for `t` while it is frozen, when the session has it.
pub(crate) fn frozen_audio(s: &Session, t: &Track, ch: usize) -> Option<Arc<SourceAudio>> {
    let audio = s.pool.get(frozen_source(s, t)?)?;
    (audio.buffer.channels.len() == ch).then(|| Arc::clone(audio))
}

/// Mixes the frozen audio of the block at `pos` into the strip's (zeroed) buffer.
pub(crate) fn play(audio: &SourceAudio, pos: Samples, frames: usize, buf: &mut [Vec<f32>]) {
    let streamed = crate::stream::render_streamed(
        audio,
        |at| {
            for (ch, dst) in buf.iter_mut().enumerate() {
                for (i, x) in dst.iter_mut().take(frames).enumerate() {
                    *x = at(ch, pos.saturating_add(i as i64));
                }
            }
        },
        Some(pos.max(0)),
    );
    if streamed {
        return;
    }
    let ahead = usize::try_from(pos.min(0).unsigned_abs()).unwrap_or(usize::MAX).min(frames);
    let from = usize::try_from(pos.max(0)).unwrap_or(usize::MAX);
    for (dst, src) in buf.iter_mut().zip(&audio.buffer.channels) {
        let src = src.get(from..).unwrap_or_default();
        for (d, x) in dst.iter_mut().take(frames).skip(ahead).zip(src) {
            *d = *x;
        }
    }
}

/// The tracks `track` sounds through and from: itself, what feeds the bus or instrument output an aux or folder reads
/// (and what feeds those), and the VCAs of the feeders.
fn heard_through(s: &Session, track: TrackId) -> Vec<&Track> {
    let mut busses: Vec<BusId> = Vec::new();
    let mut found: Vec<&Track> = s.track(track).into_iter().collect();
    let mut next = 0;
    while let Some(&t) = found.get(next) {
        next += 1;
        if !reads_bus(t) {
            continue;
        }
        if let Route::Instrument { track, .. } = t.mixer.input
            && let Some(instrument) = s.track(track).filter(|i| !i.inactive && !found.iter().any(|x| x.id == i.id))
        {
            found.push(instrument);
        }
        let Route::Bus(bus) = t.mixer.input else { continue };
        if busses.contains(&bus) {
            continue;
        }
        busses.push(bus);
        for f in s.tracks.iter().filter(|f| !f.inactive) {
            let feeds = f.mixer.output == Route::Bus(bus) || f.mixer.sends.iter().flatten().any(|x| x.target == Route::Bus(bus));
            if feeds && !found.iter().any(|x| x.id == f.id) {
                found.push(f);
            }
        }
    }
    let vcas = found.iter().skip(1).filter_map(|t| t.mixer.vca).collect::<Vec<_>>();
    found.extend(s.tracks.iter().filter(|t| t.kind == TrackKind::Vca && vcas.contains(&t.id.0)));
    found
}

fn plugin_lanes(t: &Track) -> impl Iterator<Item = &AutomationLane> {
    // The lane of slot `u8::MAX` is the fader's trim, not a plugin's.
    t.automation.iter().filter(|l| matches!(l.param, AutoParam::Plugin { slot, .. } if slot != u8::MAX))
}

/// Whether a freeze of `track` made in `a` still sounds right in `b`: nothing that was rendered
/// into it changed (clips, instrument, inserts and their automation, tempo, and for an aux or a
/// folder everything that feeds it). The fader, pan, mute, sends and names may differ, also those of an
/// instrument that only an extra output is heard of: it comes before them.
pub fn same_freeze(a: &Session, b: &Session, track: TrackId) -> bool {
    let (ta, tb) = (heard_through(a, track), heard_through(b, track));
    let rates = a.sample_rate == b.sample_rate && a.tempo == b.tempo && a.edit.delay_compensation == b.edit.delay_compensation;
    if ta.is_empty() || !rates || ta.len() != tb.len() {
        return false;
    }
    // Only a feeder's sound passes through busses and VCAs, and what it sends to an LFE channel
    // through the session's low-pass.
    if ta.len() > 1 && (heard_busses(a, &ta) != heard_busses(b, &tb) || super::lfe_lowpass_hz(a) != super::lfe_lowpass_hz(b)) {
        return false;
    }
    // By id: moving a track up or down changes no sound.
    let fader = |x: &Track, y: &Track| x.id != track && !(only_taps(&ta, x) && only_taps(&tb, y));
    ta.iter().all(|x| tb.iter().find(|y| y.id == x.id).is_some_and(|y| same_sound(a, x, b, y) && (!fader(x, y) || same_mix(x, y))))
}

/// Whether `t` feeds the tracks in `found` by the extra outputs of its instrument alone, not over a bus.
fn only_taps(found: &[&Track], t: &Track) -> bool {
    let plays = |to: &Route| matches!(to, Route::Bus(_)) && found.iter().any(|r| reads_bus(r) && r.mixer.input == *to);
    t.instrument.is_some() && !plays(&t.mixer.output) && !t.mixer.sends.iter().flatten().any(|x| plays(&x.target))
}

/// The busses the aux and folder tracks among `tracks` read, each with its format.
fn heard_busses(s: &Session, tracks: &[&Track]) -> Vec<(BusId, Option<soundcraft_model::ChannelFormat>)> {
    let read = tracks.iter().filter(|t| reads_bus(t)).filter_map(|t| match t.mixer.input {
        Route::Bus(id) => Some((id, s.busses.iter().find(|b| b.id == id).map(|b| b.format))),
        _ => None,
    });
    let mut busses: Vec<_> = read.collect();
    busses.sort_by_key(|(id, _)| *id);
    busses
}

fn same_sound(a: &Session, x: &Track, b: &Session, y: &Track) -> bool {
    let (mx, my) = (&x.mixer, &y.mixer);
    x.kind == y.kind
        && x.format == y.format
        && x.instrument == y.instrument
        && mx.inserts == my.inserts
        && mx.trim_db == my.trim_db
        && mx.phase_invert == my.phase_invert
        && (!reads_bus(x) || mx.input == my.input)
        && plugin_lanes(x).eq(plugin_lanes(y))
        && (plugin_lanes(x).next().is_none() || mx.automation_mode.reads() == my.automation_mode.reads())
        && x.clips().len() == y.clips().len()
        && x.clips().iter().zip(y.clips()).all(|(c, d)| same_clip(c, d))
        && settings(a, x) == settings(b, y)
}

/// The Clip Effects and clip gain bypasses of a track's clips and its real-time properties: what the session keeps by name.
fn settings<'a>(s: &'a Session, t: &Track) -> Vec<(&'a str, f64)> {
    let named = s.edit.values.iter().map(|(k, v)| (k.as_str(), *v)).chain(s.edit.flags.iter().map(|k| (k.as_str(), 1.0)));
    let mut kept: Vec<_> = named.filter(|(k, _)| ["rtp.", "midi.offset.", "clip_fx.", "clip_gain."].iter().any(|p| k.starts_with(p))).collect();
    if kept.is_empty() {
        return kept;
    }
    let ids: HashSet<u64> = t.clips().iter().map(|c| c.id.0).chain([t.id.0]).collect();
    kept.retain(|(k, v)| !plays_as_unset(k, *v) && k.split('.').filter_map(|p| p.parse().ok()).any(|id: u64| ids.contains(&id)));
    kept
}

/// Whether a MIDI Track Offset or real-time property plays the same as one that isn't set: Undo and Redo leave such
/// a value out.
fn plays_as_unset(name: &str, v: f64) -> bool {
    match name.split('.').next() {
        Some("rtp") if name.ends_with(".duration") => v == 100.0,
        Some("rtp" | "midi") => v.trunc() == 0.0,
        _ => false,
    }
}

/// The same clip but for its name, colour and other things that make no sound.
fn same_clip(c: &Clip, d: &Clip) -> bool {
    c.id == d.id
        && c.start == d.start
        && c.length == d.length
        && c.muted == d.muted
        && c.gain_db == d.gain_db
        && c.stretch == d.stretch
        && c.fade_in == d.fade_in
        && c.fade_out == d.fade_out
        && c.gain_env == d.gain_env
        && c.content == d.content
}

/// The faders and routing of a track that feeds a frozen one.
fn same_mix(x: &Track, y: &Track) -> bool {
    let (mx, my) = (&x.mixer, &y.mixer);
    mx.volume_db == my.volume_db
        && mx.pan == my.pan
        && mx.mute == my.mute
        && mx.surround == my.surround
        && mx.vca == my.vca
        && mx.output == my.output
        && mx.sends == my.sends
        && mx.automation_mode == my.automation_mode
        && x.automation == y.automation
        && x.inactive == y.inactive
}

/// Why a track could not be frozen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreezeError {
    /// Nothing on it to play.
    Empty,
    /// It is longer than one render can hold ([`MAX_RENDER_SAMPLES`]).
    TooLong,
}

/// Whether the sound of the tracks that `eng` renders is over after `quiet` samples without any. It takes longer with a
/// plugin that says it can go on after a pause, like a long echo. Some say that they never end.
pub(crate) fn is_over(s: &Session, eng: &MixEngine, quiet: usize) -> bool {
    let samples = |secs: f64| usize::try_from(s.sample_rate.samples(secs)).unwrap_or(usize::MAX);
    let least = samples(QUIET_SECS);
    if quiet < least {
        return false;
    }
    // An inactive track has its plugins too, but none of them is run.
    let active = s.tracks.iter().filter(|t| !t.inactive);
    let played = active.filter_map(|t| Some((t, eng.strips.get(&t.id).filter(|strip| !strip.plays_frozen)?)));
    let plugins = played.flat_map(|(t, strip)| {
        // A bypassed or inactive insert is not run, so nothing of it rings.
        let inserts = t.mixer.inserts.iter().zip(&strip.plugins).filter(|(i, _)| i.as_ref().is_some_and(|i| i.active && !i.bypass));
        strip.instrument.iter().chain(inserts.filter_map(|(_, slot)| slot.as_ref()))
    });
    let tail = plugins.map(|p| p.plugin.tail_samples()).fold(0, usize::saturating_add);
    quiet >= least.saturating_add(tail.min(samples(MAX_TAIL_SECS)))
}

/// Renders one track for freezing, some blocks at a time ([`FreezeRender::step`]). Only the track
/// and, for an aux or a folder, the tracks that feed it are rendered.
pub struct FreezeRender {
    session: Session,
    track: TrackId,
    render: RangeRender,
    out: Vec<Vec<f32>>,
    /// The last clip or plugin automation of what is rendered: nothing ends the render before it.
    end: usize,
    /// Longest render, and what it holds when it is the memory limit that ends it.
    cap: usize,
    limit: usize,
    /// Samples up to and including the last one heard.
    heard: usize,
    /// How late the rendered sound is.
    age: SignalAge,
    /// The read failures there already were.
    unread: Vec<(SourceId, u64)>,
}

impl FreezeRender {
    pub fn new(s: &Session, track: TrackId) -> Result<FreezeRender, FreezeError> {
        let mut session = s.clone();
        let through: Vec<TrackId> = heard_through(s, track).iter().map(|t| t.id).collect();
        for t in &mut session.tracks {
            t.mixer.solo = false;
            t.mixer.record_arm = false;
            t.mixer.input_monitor = false;
            if t.id == track {
                t.frozen = false;
                t.inactive = false;
                // The strip keeps what it plays before the fader only for a pre-fader send.
                t.mixer.sends = vec![Some(soundcraft_model::SendSlot { pre_fader: true, ..soundcraft_model::SendSlot::new(Route::None) })];
                t.mixer.output = Route::None;
            } else if !through.contains(&t.id) {
                t.inactive = true;
                // Its plugins would be made for nothing.
                t.mixer.inserts.clear();
                t.instrument = None;
            }
        }
        let target = session.track(track).ok_or(FreezeError::Empty)?;
        let ch = strip_channels(target, main_channels(&session));
        let last = |t: &Track| {
            let points = plugin_lanes(t).flat_map(|l| l.points.iter().map(|p| p.at)).max().unwrap_or(0);
            // A track of notes plays later than its clips by its MIDI Track Offset.
            let late = super::midi::midi_offset(&session, t).max(0);
            // One that is frozen plays its render, which may ring long after its clips.
            let render = frozen_source(&session, t)
                .and_then(|id| session.pool.get(id))
                .map_or(0, |a| i64::try_from(crate::source_frames(a)).unwrap_or(i64::MAX));
            t.clips().iter().map(Clip::end).max().unwrap_or(0).saturating_add(late).max(points).max(render)
        };
        let end = through.iter().filter_map(|id| session.track(*id)).map(last).max().unwrap_or(0);
        if end <= 0 {
            return Err(FreezeError::Empty);
        }
        let frames = |n: Samples| usize::try_from(n.max(0)).unwrap_or(usize::MAX);
        let limit = MAX_RENDER_SAMPLES / ch.max(1);
        if frames(end) >= limit {
            return Err(FreezeError::TooLong);
        }
        let tail = s.sample_rate.samples(MAX_TAIL_SECS);
        let cap = frames(end.max(s.content_end()).saturating_add(tail));
        let range = Range::new(0, i64::try_from(cap.min(limit)).unwrap_or(i64::MAX));
        let render = RangeRender::tapped(&session, Tap::PreFader(track), range, BLOCK);
        Ok(FreezeRender {
            track,
            render,
            out: vec![Vec::new(); ch],
            end: frames(end),
            cap,
            limit,
            heard: 0,
            age: SignalAge::Known(0),
            unread: crate::read_failures_by_source(&session),
            session,
        })
    }

    pub fn track(&self) -> TrackId {
        self.track
    }

    /// How many samples late the sound in the render is: with delay compensation off its plugins' delay
    /// is still in it, and so is that of a return that feeds a return. `None` when it is a mix of
    /// sounds that aren't equally late.
    pub fn late(&self) -> Option<usize> {
        match self.age {
            SignalAge::Mixed => None,
            SignalAge::Known(age) => Some(usize::try_from(age).unwrap_or(usize::MAX)),
            SignalAge::Empty => Some(0),
        }
    }

    /// How far the render is through the track, 0 to 1. The tail after it is not counted.
    pub fn progress(&self) -> f32 {
        let done = self.out.first().map_or(0, Vec::len);
        (done as f32 / self.end.max(1) as f32).min(1.0)
    }

    /// Whether some of the audio read so far could not be read from its file, and so was silent.
    pub fn read_failed(&self) -> bool {
        crate::read_failures_since(&self.session, self.render.rendered(), &self.unread) > 0
    }

    /// A plugin this render plays without: one that isn't installed or doesn't load, or that broke
    /// partway. Its track and its id.
    pub fn plugin_left_out(&self) -> Option<(TrackId, &str)> {
        let tracks = &self.session.tracks;
        let read = |to: &Route| matches!(to, Route::Bus(_)) && tracks.iter().any(|t| !t.inactive && reads_bus(t) && t.mixer.input == *to);
        // A muted track still feeds its pre-fader sends.
        let sends = |t: &Track| t.mixer.sends.iter().flatten().any(|x| x.pre_fader && read(&x.target));
        // Nor does a mute keep the extra outputs of an instrument from what plays them.
        let taps = |t: &Track| tracks.iter().any(|r| !r.inactive && reads_bus(r) && plays_output_of(r, t));
        let heard = |t: &&Track| !t.inactive && (t.id == self.track || !t.mixer.mute || sends(t) || taps(t));
        tracks.iter().filter(heard).find_map(|t| {
            // A frozen one plays its render, without its plugins.
            let strip = self.render.eng.strips.get(&t.id).filter(|s| !s.plays_frozen)?;
            let inserts = t.mixer.inserts.iter().zip(&strip.plugins).filter_map(|(i, slot)| Some((i.as_ref()?, slot)));
            let out = |(i, slot): &(&soundcraft_model::Insert, &Option<PluginSlot>)| i.active && !i.bypass && slot.as_ref().is_none_or(|p| p.failed);
            let instrument = t.instrument.as_ref().map(|i| (i, &strip.instrument));
            instrument.into_iter().chain(inserts).find(out).map(|(i, _)| (t.id, i.plugin.as_str()))
        })
    }

    /// Renders blocks while `more` says so. The track's audio from sample 0 once it is done.
    pub fn step(&mut self, mut more: impl FnMut() -> bool) -> Result<Option<Vec<Vec<f32>>>, FreezeError> {
        loop {
            let Some((chunk, n)) = self.render.next_block(&self.session) else {
                // Still sounding where the memory limit is, short of the place a sound that never
                // ends is cut: part of the track would be missing.
                return if self.limit < self.cap && !is_over(&self.session, &self.render.eng, self.limit.saturating_sub(self.heard)) {
                    Err(FreezeError::TooLong)
                } else {
                    Ok(Some(self.finish()))
                };
            };
            let at = self.out.first().map_or(0, Vec::len);
            let silent = self.heard == 0;
            for (o, c) in self.out.iter_mut().zip(chunk) {
                let c = c.get(..n).unwrap_or_default();
                if let Some(i) = c.iter().rposition(|x| x.abs() > QUIET) {
                    self.heard = self.heard.max(at + i + 1);
                }
                o.extend_from_slice(c);
            }
            // As it is where the track is first heard: a return's sends can be down before that, and a
            // plugin's lookahead can change later.
            if silent && self.heard > 0 {
                self.age = self.render.left_in(self.track);
            }
            if is_over(&self.session, &self.render.eng, (at + n).saturating_sub(self.heard.max(self.end))) {
                return Ok(Some(self.finish()));
            }
            if !more() {
                return Ok(None);
            }
        }
    }

    fn finish(&mut self) -> Vec<Vec<f32>> {
        let mut out = std::mem::take(&mut self.out);
        // (what is under the quiet level is kept: a reverb the track is sent to adds it up)
        let last = out.iter().filter_map(|c| c.iter().rposition(|x| x.abs() > SILENT)).max().unwrap_or(0);
        out.iter_mut().for_each(|c| {
            c.truncate(last + 1);
            c.shrink_to_fit();
        });
        out
    }
}

/// The tracks that feed an aux or folder, which a freeze of it holds the sound of.
pub fn feeds(s: &Session, track: TrackId) -> Vec<TrackId> {
    heard_through(s, track).iter().skip(1).map(|t| t.id).collect()
}

/// Whether the input of `reader` is an output of the instrument on `t`.
fn plays_output_of(reader: &Track, t: &Track) -> bool {
    matches!(&reader.mixer.input, Route::Instrument { track, .. } if *track == t.id)
}

/// Whether a frozen `t` plays live all the same while the transport runs: a track that hears its input does, an aux
/// while a solo or a live input among its `feeds` may change what reaches it, and an instrument while another track
/// plays one of its extra outputs, which aren't in its render.
fn plays_live(s: &Session, t: &Track, feeds: &[TrackId], any_solo: bool) -> bool {
    let hears_input = |t: &Track| t.mixer.record_arm || t.mixer.input_monitor || crate::plays_live_input(t);
    let alone = |t: &Track| hears_input(t) || (reads_bus(t) && any_solo);
    // An audio track plays its input only while it hears it.
    let taps = |r: &Track| plays_output_of(r, t) && !r.inactive && (alone(r) || (reads_bus(r) && !has_render(s, r)));
    alone(t) || feeds.iter().any(|id| s.track(*id).is_some_and(hears_input)) || (t.instrument.is_some() && s.tracks.iter().any(taps))
}

/// Whether `track` is heard by its render while the transport runs, and not by its plugins.
pub fn plays_render(s: &Session, track: &Track) -> bool {
    has_render(s, track) && !plays_live(s, track, &feeds(s, track.id), crate::routing::any_solo(s))
}

/// Whether a strip plays its frozen audio in this block. While the transport is stopped, everything plays live: only live
/// input is heard then.
pub(crate) fn plays_frozen(s: &Session, t: &Track, strip: &Strip, stopped: bool, any_solo: bool) -> bool {
    strip.frozen.is_some() && !stopped && !plays_live(s, t, &strip.frozen_feeds, any_solo)
}
