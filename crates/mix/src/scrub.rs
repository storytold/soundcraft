//! Allocation-free single-track audio sampling for realtime timeline scrubbing.
//!
//! Reads a track's active audio clips at any fractional sample position (forward or backward),
//! applying clip gain, clip fades, crossfade overlaps, track volume and stereo pan without
//! mutating session solo state.

use super::{
    AutoParam, BusId, ChannelFormat, Clip, ClipContent, MAX_CHANNELS, PanLaw, Route, Samples, Session, Track, TrackId, TrackKind, db_to_gain, gains,
};
use crate::automation::{pan_at, volume_level};
use crate::pan::itu_stereo_fold;
use crate::routing::reads_bus;

/// Advance the streamed-audio hint round once per realtime scrub callback so disk prefetching
/// continues to accept hints as the scrub head moves beyond the initially cued window.
pub fn next_scrub_round() {
    crate::stream::next_render_round();
}

/// Whether `track` is audible and has a non-muted route (Main, or an Aux/Folder bus chain) that
/// reaches the Main output at `pos`. Uses `visited` for cycle-safe graph traversal without
/// allocating once `visited` has capacity for the session's busses.
pub fn scrub_track_reaches_main(s: &Session, track: TrackId, pos: Samples, visited: &mut Vec<BusId>) -> bool {
    let Some(t) = s.track(track).filter(|t| !t.inactive) else { return false };
    if is_track_muted(s, t, pos) {
        return false;
    }
    visited.clear();
    track_reaches_main(s, t, pos, visited)
}

/// Sample one track's audio clips at fractional timeline sample `pos`, returning stereo `(L, R)`.
///
/// Only the named track contributes (audition-solo), and no heap allocation or locking occurs.
/// Inactive or muted tracks (manual, VCA, or Read-mode mute automation), tracks with No Output
/// and no active sends, and muted clips produce silence. Track trim, volume/pan automation,
/// surround fold-down, and active master faders apply just as they do during normal playback.
pub fn scrub_track_stereo(s: &Session, track: TrackId, pos: f64) -> (f32, f32) {
    if !pos.is_finite() || pos < 0.0 {
        return (0.0, 0.0);
    }
    let mut visited = Vec::with_capacity(s.busses.len());
    if !scrub_track_reaches_main(s, track, pos.floor() as Samples, &mut visited) {
        return (0.0, 0.0);
    }
    scrub_track_stereo_checked(s, track, pos)
}

/// Sample one track's audio clips assuming [`scrub_track_reaches_main`] was already checked for
/// this callback block. Performs zero graph traversal and zero allocations per sample.
pub fn scrub_track_stereo_checked(s: &Session, track: TrackId, pos: f64) -> (f32, f32) {
    if !pos.is_finite() || pos < 0.0 {
        return (0.0, 0.0);
    }
    let Some(t) = s.track(track).filter(|t| !t.inactive) else { return (0.0, 0.0) };
    let pos_i = pos.floor() as Samples;
    if is_track_muted(s, t, pos_i) {
        return (0.0, 0.0);
    }
    let vca_db = if let Some(vid) = t.mixer.vca
        && let Some(vca) = s.tracks.iter().find(|x| x.id.0 == vid && x.kind == TrackKind::Vca)
    {
        volume_level(vca).at(0, pos_i)
    } else {
        0.0
    };
    let mut master_gain = 1.0f32;
    for m in s.tracks.iter().filter(|m| m.kind == TrackKind::Master && !m.inactive) {
        master_gain *= db_to_gain(volume_level(m).at(0, pos_i));
    }
    if master_gain == 0.0 {
        return (0.0, 0.0);
    }
    let (mut l, mut r) = (0.0f32, 0.0f32);
    let track_ch = t.format.channels();
    let mut is_stereo = track_ch > 1;
    for clip in t.clips() {
        if clip.muted {
            continue;
        }
        let start = clip.start as f64;
        let end = clip.end() as f64;
        if pos < start || pos >= end {
            continue;
        }
        let (cl, cr, clip_stereo) = sample_clip(s, clip, pos, t.format);
        is_stereo |= clip_stereo;
        l += cl;
        r += cr;
    }
    if l == 0.0 && r == 0.0 {
        return (0.0, 0.0);
    }
    let vol = db_to_gain((volume_level(t).at(0, pos_i) + t.mixer.trim_db + vca_db).min(12.0)) * master_gain;
    if track_ch > 2 {
        return (l * vol, r * vol);
    }
    if !is_stereo {
        let p = pan_at(t, 0, pos_i);
        let (gl, gr) = gains(p, PanLaw::Minus3);
        return (l * vol * gl, l * vol * gr);
    }
    let pl = pan_at(t, 0, pos_i);
    let pr = pan_at(t, 1, pos_i);
    let (ll, lr) = gains(pl, PanLaw::Zero);
    let (rl, rr) = gains(pr, PanLaw::Zero);
    ((l * ll + r * rl) * vol, (l * lr + r * rr) * vol)
}

fn is_track_muted(s: &Session, t: &Track, pos: Samples) -> bool {
    if t.mixer.mute {
        return true;
    }
    if t.mixer.automation_mode.reads()
        && let Some(lane) = t.lane(&AutoParam::Mute).filter(|l| !l.points.is_empty())
        && lane.value_at(pos, 0.0) >= 0.5
    {
        return true;
    }
    if let Some(vid) = t.mixer.vca
        && let Some(vca) = s.tracks.iter().find(|x| x.id.0 == vid && x.kind == TrackKind::Vca)
        && vca.mixer.mute
    {
        return true;
    }
    false
}

fn track_reaches_main(s: &Session, t: &Track, pos: Samples, visited: &mut Vec<BusId>) -> bool {
    match t.mixer.output {
        Route::Main => return true,
        Route::Bus(b) if bus_reaches_main(s, b, pos, visited) => return true,
        _ => {}
    }
    t.mixer.sends.iter().flatten().any(|snd| !snd.mute && matches!(snd.target, Route::Bus(b) if bus_reaches_main(s, b, pos, visited)))
}

fn bus_reaches_main(s: &Session, bus: BusId, pos: Samples, visited: &mut Vec<BusId>) -> bool {
    if visited.contains(&bus) {
        return false;
    }
    visited.push(bus);
    s.tracks
        .iter()
        .filter(|a| reads_bus(a) && !a.inactive && !is_track_muted(s, a, pos) && a.mixer.input == Route::Bus(bus))
        .any(|a| track_reaches_main(s, a, pos, visited))
}

fn sample_clip(s: &Session, clip: &Clip, pos: f64, track_fmt: ChannelFormat) -> (f32, f32, bool) {
    let ClipContent::Audio { source, offset } = clip.content else { return (0.0, 0.0, false) };
    let Some(audio) = s.pool.get(source) else { return (0.0, 0.0, false) };
    let nsrc = audio.buffer.channels.len();
    if nsrc == 0 {
        return (0.0, 0.0, false);
    }
    let stretch = if clip.stretch.is_finite() && clip.stretch > 0.0 { clip.stretch } else { 1.0 };
    let rel = pos - clip.start as f64;
    let rel_i = (rel.floor() as i64).clamp(0, clip.length);
    let gain = clip.gain_at(rel_i);
    if gain == 0.0 {
        return (0.0, 0.0, nsrc > 1);
    }
    let src_f = offset as f64 + rel / stretch;
    if src_f < 0.0 {
        return (0.0, 0.0, nsrc > 1);
    }
    let i0 = src_f.floor() as i64;
    let fr = (src_f - i0 as f64) as f32;
    let (mut l, mut r) = (0.0f32, 0.0f32);
    let surround = track_fmt.channels() > 2 && nsrc > 2;
    let streamed = crate::stream::render_streamed(
        audio,
        |at| {
            if surround {
                (l, r) = fold_channels(track_fmt, nsrc, |c| interp(|x| at(c, x), i0, fr));
            } else {
                l = interp(|x| at(0, x), i0, fr);
                r = if nsrc > 1 { interp(|x| at(1, x), i0, fr) } else { l };
            }
        },
        Some(i0),
    );
    if !streamed {
        if surround {
            (l, r) = fold_channels(track_fmt, nsrc, |c| {
                let ch = audio.buffer.channels.get(c).map(Vec::as_slice).unwrap_or(&[]);
                interp(|x| usize::try_from(x).ok().and_then(|u| ch.get(u)).copied().unwrap_or(0.0), i0, fr)
            });
        } else {
            let ch0 = audio.buffer.channels.first().map(Vec::as_slice).unwrap_or(&[]);
            let ch1 = audio.buffer.channels.get(1).map(Vec::as_slice).unwrap_or(ch0);
            l = interp(|x| usize::try_from(x).ok().and_then(|u| ch0.get(u)).copied().unwrap_or(0.0), i0, fr);
            r = interp(|x| usize::try_from(x).ok().and_then(|u| ch1.get(u)).copied().unwrap_or(0.0), i0, fr);
        }
    }
    (l * gain, r * gain, nsrc > 1)
}

fn fold_channels(fmt: ChannelFormat, nsrc: usize, mut sample: impl FnMut(usize) -> f32) -> (f32, f32) {
    let speakers = fmt.speakers();
    if speakers.len() != fmt.channels() {
        let w = sample(0) * std::f32::consts::FRAC_1_SQRT_2;
        return (w, w);
    }
    let (mut l, mut r) = (0.0f32, 0.0f32);
    for (c, sp) in speakers.iter().enumerate().take(nsrc.min(MAX_CHANNELS)) {
        let (gl, gr) = itu_stereo_fold(*sp);
        if gl == 0.0 && gr == 0.0 {
            continue;
        }
        let s = sample(c);
        l += s * gl;
        r += s * gr;
    }
    (l, r)
}

fn interp(mut at: impl FnMut(i64) -> f32, i0: i64, fr: f32) -> f32 {
    let a = if i0 >= 0 { at(i0) } else { 0.0 };
    let b = if i0.saturating_add(1) >= 0 { at(i0.saturating_add(1)) } else { 0.0 };
    a + (b - a) * fr
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::{ChannelFormat, Clip, ClipId, Fade, FadeShape, Session, SourceAudio, SourceId, TrackKind};
    use std::sync::Arc;

    fn mono_source(samples: Vec<f32>) -> Arc<SourceAudio> {
        Arc::new(SourceAudio::new(AudioBuffer { channels: vec![samples], sample_rate: 48_000 }))
    }

    #[test]
    fn scrub_solos_only_the_requested_track_and_interpolates_fractionally() {
        let mut s = Session::default();
        s.pool.insert(SourceId(1), mono_source(vec![0.0, 0.2, 0.4, 0.6, 0.8]));
        s.pool.insert(SourceId(2), mono_source(vec![1.0; 10]));

        let ta = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("VO"));
        s.track_mut(ta).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(1), "vo", SourceId(1), 0, 100, 5));
        let tb = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Music"));
        s.track_mut(tb).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(2), "mus", SourceId(2), 0, 100, 5));

        // Scrubbing VO at 101.5 hears only VO (interpolated between 0.2 and 0.4 => 0.3, panned centre).
        let (l, r) = scrub_track_stereo(&s, ta, 101.5);
        let expected = 0.3 * gains(0.0, PanLaw::Minus3).0;
        assert!((l - expected).abs() < 1e-4 && (r - expected).abs() < 1e-4, "got ({l}, {r}), want ~{expected}");

        // Outside clip bounds returns silence even though Music is on another track.
        assert_eq!(scrub_track_stereo(&s, ta, 50.0), (0.0, 0.0));
        assert_eq!(scrub_track_stereo(&s, ta, 105.0), (0.0, 0.0));
        assert_eq!(scrub_track_stereo(&s, ta, -5.0), (0.0, 0.0));
    }

    #[test]
    fn scrub_sums_crossfaded_clips_and_respects_volume_and_pan() {
        let mut s = Session::default();
        s.pool.insert(SourceId(1), mono_source(vec![1.0; 20]));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("DX"));
        let tr = s.track_mut(t).unwrap();
        tr.mixer.pan = vec![1.0]; // hard right
        tr.mixer.volume_db = -6.0;
        let mut a = Clip::audio(ClipId(1), "a", SourceId(1), 0, 0, 10);
        a.fade_out = Fade { len: 4, shape: FadeShape::Linear, curvature: 0.0 };
        let mut b = Clip::audio(ClipId(2), "b", SourceId(1), 0, 6, 10);
        b.fade_in = Fade { len: 4, shape: FadeShape::Linear, curvature: 0.0 };
        let clips = &mut tr.playlist_mut().unwrap().clips;
        clips.push(a);
        clips.push(b);

        let (l, r) = scrub_track_stereo(&s, t, 8.0);
        assert!(l.abs() < 1e-5, "hard-right pan should leave L silent, got {l}");
        assert!(r > 0.2, "crossfade midpoint should be audible on R, got {r}");
    }

    #[test]
    fn scrub_skips_muted_clips() {
        let mut s = Session::default();
        s.pool.insert(SourceId(1), mono_source(vec![0.8; 20]));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("VO"));
        let mut muted = Clip::audio(ClipId(1), "muted", SourceId(1), 0, 0, 10);
        muted.muted = true;
        let active = Clip::audio(ClipId(2), "active", SourceId(1), 0, 10, 10);
        let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
        clips.push(muted);
        clips.push(active);

        assert_eq!(scrub_track_stereo(&s, t, 5.0), (0.0, 0.0), "muted clip should scrub as silence");
        let (l, r) = scrub_track_stereo(&s, t, 15.0);
        assert!(l > 0.4 && r > 0.4, "unmuted clip should remain audible, got ({l}, {r})");
    }

    #[test]
    fn scrub_skips_inactive_tracks_and_honors_active_master_fader() {
        let mut s = Session::default();
        s.pool.insert(SourceId(1), mono_source(vec![0.8; 20]));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("VO"));
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(1), "vo", SourceId(1), 0, 0, 20));

        let (base_l, _) = scrub_track_stereo(&s, t, 5.0);
        assert!(base_l > 0.4, "active track should be audible, got {base_l}");

        // Active master fader at -12 dB attenuates scrub audio by ~0.25x.
        let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Master"));
        s.track_mut(m).unwrap().mixer.volume_db = -12.0;
        let (att_l, _) = scrub_track_stereo(&s, t, 5.0);
        let expected = base_l * db_to_gain(-12.0);
        assert!((att_l - expected).abs() < 1e-4, "master fader should attenuate scrub: got {att_l}, want {expected}");

        // An inactive master fader does not attenuate scrub audio.
        s.track_mut(m).unwrap().inactive = true;
        let (unatt_l, _) = scrub_track_stereo(&s, t, 5.0);
        assert!((unatt_l - base_l).abs() < 1e-5, "inactive master should not attenuate scrub: got {unatt_l}, want {base_l}");

        // An inactive audio track produces silence when scrubbed.
        s.track_mut(t).unwrap().inactive = true;
        assert_eq!(scrub_track_stereo(&s, t, 5.0), (0.0, 0.0), "inactive track must scrub as silence");
    }

    #[test]
    fn scrub_respects_track_mute_no_output_and_volume_pan_automation() {
        use soundcraft_model::{AutomationLane, AutomationMode};
        let mut s = Session::default();
        s.pool.insert(SourceId(1), mono_source(vec![0.8; 20]));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("VO"));
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(1), "vo", SourceId(1), 0, 0, 20));

        // Manual mute silences scrub.
        s.track_mut(t).unwrap().mixer.mute = true;
        assert_eq!(scrub_track_stereo(&s, t, 5.0), (0.0, 0.0), "muted track must scrub as silence");
        s.track_mut(t).unwrap().mixer.mute = false;

        // No Output (with no active sends) silences scrub.
        s.track_mut(t).unwrap().mixer.output = Route::None;
        assert_eq!(scrub_track_stereo(&s, t, 5.0), (0.0, 0.0), "No Output track must scrub as silence");
        s.track_mut(t).unwrap().mixer.output = Route::Main;

        // Read-mode volume & pan automation override static mixer settings.
        let tr = s.track_mut(t).unwrap();
        tr.mixer.automation_mode = AutomationMode::Read;
        tr.mixer.volume_db = 0.0;
        tr.mixer.pan = vec![-1.0]; // static hard left
        let mut vol_lane = AutomationLane::new(AutoParam::Volume);
        vol_lane.set_point(0, -12.0);
        let mut pan_lane = AutomationLane::new(AutoParam::Pan(0));
        pan_lane.set_point(0, 1.0); // automated hard right
        tr.automation.push(vol_lane);
        tr.automation.push(pan_lane);
        let (l, r) = scrub_track_stereo(&s, t, 5.0);
        assert!(l.abs() < 1e-5, "automated hard-right pan should leave L silent, got {l}");
        let expected_r = 0.8 * db_to_gain(-12.0);
        assert!((r - expected_r).abs() < 1e-4, "automated -12 dB volume should apply: got {r}, want {expected_r}");

        // Read-mode mute automation silences scrub where active.
        let mut mute_lane = AutomationLane::new(AutoParam::Mute);
        mute_lane.set_point(0, 1.0);
        s.track_mut(t).unwrap().automation.push(mute_lane);
        assert_eq!(scrub_track_stereo(&s, t, 5.0), (0.0, 0.0), "mute automation must silence scrub");
    }

    #[test]
    fn scrub_requires_bus_route_to_reach_main() {
        let mut s = Session::default();
        s.pool.insert(SourceId(1), mono_source(vec![0.8; 20]));
        let bus = s.add_bus("Sub", ChannelFormat::Stereo);
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("VO"));
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(1), "vo", SourceId(1), 0, 0, 20));
        s.track_mut(t).unwrap().mixer.output = Route::Bus(bus);

        // Internal bus with no Aux returning to Main scrubs as silence.
        assert_eq!(scrub_track_stereo(&s, t, 5.0), (0.0, 0.0), "unreturned bus must scrub as silence");

        // Adding an active Aux returning `bus` to Main makes the track audible during scrub.
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Sub Aux"));
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        s.track_mut(aux).unwrap().mixer.output = Route::Main;
        let (l, r) = scrub_track_stereo(&s, t, 5.0);
        assert!(l > 0.4 && r > 0.4, "bus returned to Main via Aux should scrub audibly, got ({l}, {r})");

        // Muting the return Aux silences the bus path again.
        s.track_mut(aux).unwrap().mixer.mute = true;
        assert_eq!(scrub_track_stereo(&s, t, 5.0), (0.0, 0.0), "muted return Aux must silence scrub");
        s.track_mut(aux).unwrap().mixer.mute = false;

        // Read-mode mute automation on the return Aux silences scrub as well.
        use soundcraft_model::{AutomationLane, AutomationMode};
        let mut aux_mute = AutomationLane::new(AutoParam::Mute);
        aux_mute.set_point(0, 1.0);
        s.track_mut(aux).unwrap().mixer.automation_mode = AutomationMode::Read;
        s.track_mut(aux).unwrap().automation.push(aux_mute);
        assert_eq!(scrub_track_stereo(&s, t, 5.0), (0.0, 0.0), "mute-automated return Aux must silence scrub");
    }

    #[test]
    fn scrub_handles_looped_aux_without_stalling() {
        let mut s = Session::default();
        s.pool.insert(SourceId(1), mono_source(vec![0.8; 20]));
        let bus = s.add_bus("Loop", ChannelFormat::Stereo);
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("VO"));
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(1), "vo", SourceId(1), 0, 0, 20));
        s.track_mut(t).unwrap().mixer.output = Route::Bus(bus);

        // Create a feedback loop: Aux reads `bus` and both outputs and sends back into `bus` with no Main return.
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Loop Aux"));
        let tr = s.track_mut(aux).unwrap();
        tr.mixer.input = Route::Bus(bus);
        tr.mixer.output = Route::Bus(bus);
        let mut send = soundcraft_model::SendSlot::new(Route::Bus(bus));
        send.level_db = 0.0;
        tr.mixer.sends[0] = Some(send);

        assert_eq!(scrub_track_stereo(&s, t, 5.0), (0.0, 0.0), "looped bus with no Main return must terminate and stay silent");
    }

    /// A surround track scrubs as it plays: folded down to stereo, with its centre and surrounds.
    #[test]
    fn scrub_plays_every_channel_of_a_surround_track() {
        let mut s = Session::default();
        // 5.1 (L R C LFE Ls Rs) with signal in the centre only, as dialogue is.
        let mut channels = vec![vec![0.0f32; 4800]; 6];
        channels[2] = vec![0.5; 4800];
        s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(AudioBuffer { channels, sample_rate: 48_000 })));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Surround51, Some("DX"));
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(1), "dx", SourceId(1), 0, 0, 4800));
        let played = crate::render_range(&s, soundcraft_time::Range::new(0, 4800), 512)[0][2000];
        assert!(played > 0.3, "playback folds the centre into both sides: {played}");
        let (l, r) = scrub_track_stereo(&s, t, 2000.0);
        assert!((l - played).abs() < 1e-3 && (r - played).abs() < 1e-3, "scrub ({l}, {r}), playback {played}");
    }

    /// The input trim changes what is played, so it changes what is scrubbed.
    #[test]
    fn scrub_applies_the_input_trim() {
        let mut s = Session::default();
        s.pool.insert(SourceId(1), mono_source(vec![0.8; 4800]));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("VO"));
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(1), "vo", SourceId(1), 0, 0, 4800));
        s.track_mut(t).unwrap().mixer.trim_db = -20.0;
        let played = crate::render_range(&s, soundcraft_time::Range::new(0, 4800), 512)[0][2000];
        let (l, _) = scrub_track_stereo(&s, t, 2000.0);
        assert!((l - played).abs() < 1e-3, "scrub {l}, playback {played}");
    }
}
