use super::*;
use soundcraft_dsp::ParamAdmission;

#[path = "../../clap-host/tests/common/mod.rs"]
mod clap_fixture;

/// A stream that builds; `starts` says whether the device lets it play (it can refuse after a
/// reconnect).
struct Fake {
    starts: bool,
}

impl cpal::traits::StreamTrait for Fake {
    /// Play reports the device's refusal when `starts` is false.
    fn play(&self) -> Result<(), cpal::Error> {
        if self.starts { Ok(()) } else { Err(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable)) }
    }
    /// Pause always succeeds on the fake stream.
    fn pause(&self) -> Result<(), cpal::Error> {
        Ok(())
    }
    /// The fake stream reports 0 frames, which says nothing about a buffer (see
    /// `a_stream_that_reports_no_buffer_size_has_no_running_buffer`).
    fn buffer_size(&self) -> Result<cpal::FrameCount, cpal::Error> {
        Ok(0)
    }
    /// The fake stream has no usable clock; these tests do not read it.
    fn now(&self) -> cpal::StreamInstant {
        cpal::StreamInstant::from_nanos(0)
    }
}

#[test]
fn a_stream_that_reports_no_buffer_size_has_no_running_buffer() {
    // The fake reports 0 frames, which says nothing about the device.
    assert_eq!(stream::running_buffer(&Fake { starts: true }), None);
}

#[test]
fn a_stream_that_will_not_start_is_reported_as_failed() {
    assert!(!start_stream(&Fake { starts: false }));
    assert!(start_stream(&Fake { starts: true }));
}

#[test]
fn the_first_config_that_starts_wins_and_later_ones_are_not_tried() {
    let mut tried = Vec::new();
    let won = first_started(
        [1u32, 2, 3],
        |&n| {
            tried.push(n);
            Ok::<_, String>(Fake { starts: n != 1 })
        },
        start_stream,
    );
    assert_eq!(won.map(|(n, _)| n), Some(2));
    assert_eq!(tried, vec![1, 2]);
}

#[test]
fn a_config_that_fails_to_build_falls_through_to_the_next() {
    let won = first_started([1u32, 2], |&n| if n == 1 { Err("no such buffer size".to_string()) } else { Ok(Fake { starts: true }) }, start_stream);
    assert_eq!(won.map(|(n, _)| n), Some(2));
}

/// Build a cpal configuration range for tests with a 64..1024-frame buffer.
fn range(channels: u16, min: u32, max: u32, format: cpal::SampleFormat) -> cpal::SupportedStreamConfigRange {
    cpal::SupportedStreamConfigRange::new(channels, min, max, cpal::SupportedBufferSize::Range { min: 64, max: 1024 }, format)
}

#[test]
fn output_config_accepts_packed_pcm() {
    let configs = [range(2, 44_100, 48_000, cpal::SampleFormat::I24), range(10, 44_100, 48_000, cpal::SampleFormat::I24)];
    let (config, _, format) = pick_output_config(&configs, &[48_000], 2).unwrap();
    assert_eq!(config.channels, 2);
    assert_eq!(format, cpal::SampleFormat::I24);
}

/// Rates are tried in order, so a stale configured rate falls through to the session rate; when no requested rate
/// is offered the caller uses the device default and resamples.
#[test]
fn output_config_uses_the_first_requested_rate_the_device_offers() {
    let configs = [
        range(2, 44_100, 48_000, cpal::SampleFormat::I16),
        range(2, 44_100, 96_000, cpal::SampleFormat::F32),
        range(8, 44_100, 96_000, cpal::SampleFormat::F32),
    ];
    let (config, buffers, format) = pick_output_config(&configs, &[96_000, 48_000], 8).unwrap();
    assert_eq!((config.sample_rate, config.channels, config.buffer_size), (96_000, 8, cpal::BufferSize::Default));
    assert_eq!(format, cpal::SampleFormat::F32);
    assert_eq!(buffers, cpal::SupportedBufferSize::Range { min: 64, max: 1024 });
    // 192 kHz is not offered: the session's 48 kHz is tried next.
    let (config, _, format) = pick_output_config(&configs, &[192_000, 48_000], 8).unwrap();
    assert_eq!((config.sample_rate, config.channels, format), (48_000, 8, cpal::SampleFormat::F32));
    // No requested rate is offered: the caller uses the device's default config and resamples.
    assert!(pick_output_config(&configs, &[192_000], 8).is_none());
}

/// An interface that offers only more channels than the mix (an RME Fireface UFX on Core Audio
/// lists one 30-channel configuration) still opens at the chosen rate. The device default would
/// be the rate the interface happens to run at; opening the input at the chosen rate then
/// switches the device and ends the output stream.
#[test]
fn a_wider_only_device_still_opens_at_the_chosen_rate() {
    let ufx = [range(30, 44_100, 192_000, cpal::SampleFormat::F32)];
    assert!(pick_output_config(&ufx, &[48_000], 2).is_none(), "the main-width pick leaves it to the fallback");
    let (config, buffers, format) = pick_wider_output_config(&ufx, &[48_000]).unwrap();
    assert_eq!((config.sample_rate, config.channels, format), (48_000, 30, cpal::SampleFormat::F32));
    assert_eq!(buffers, cpal::SupportedBufferSize::Range { min: 64, max: 1024 });
    // The fewest channels above the mix win, then a preferred format; rates are tried in order.
    let configs = [
        range(16, 44_100, 48_000, cpal::SampleFormat::F32),
        range(8, 44_100, 48_000, cpal::SampleFormat::I16),
        range(8, 44_100, 48_000, cpal::SampleFormat::F32),
        range(4, 96_000, 96_000, cpal::SampleFormat::F32),
    ];
    let (config, _, format) = pick_wider_output_config(&configs, &[192_000, 48_000]).unwrap();
    assert_eq!((config.sample_rate, config.channels, format), (48_000, 8, cpal::SampleFormat::F32));
    // Mono only, or no requested rate: the device default after all.
    assert!(pick_wider_output_config(&[range(1, 44_100, 48_000, cpal::SampleFormat::F32)], &[48_000]).is_none());
    assert!(pick_wider_output_config(&ufx, &[22_050]).is_none());
}

/// When the stream at the picked rate will not build (a device that refuses the rate change or
/// does not settle in time), the device default is tried last, before the silent clock, with the
/// chosen buffer size first. A default equal to the picked config is not tried twice. Each is
/// tried at the device's own buffer by size, when that is known, before cpal's default, and an
/// attempt at another size than the one asked for is reported as the device's default buffer.
#[test]
fn a_device_that_refuses_the_picked_rate_falls_back_to_its_default_config() {
    let config = |rate, channels, buffer| cpal::StreamConfig { channels, sample_rate: rate, buffer_size: buffer };
    let picked = (config(48_000, 30, cpal::BufferSize::Fixed(256)), cpal::SampleFormat::F32, Some((15, 3072)));
    let default = (config(44_100, 30, cpal::BufferSize::Fixed(256)), cpal::SampleFormat::I32, None);
    let attempts = output_attempts(Some(picked), Some(default), None);
    let summary: Vec<_> = attempts.iter().map(|a| (a.config.sample_rate, a.config.buffer_size, a.default)).collect();
    assert_eq!(
        summary,
        vec![
            (48_000, cpal::BufferSize::Fixed(256), false),
            (48_000, cpal::BufferSize::Default, false),
            (44_100, cpal::BufferSize::Fixed(256), true),
            (44_100, cpal::BufferSize::Default, true),
        ]
    );
    let mut tried = Vec::new();
    let won = first_started(
        attempts,
        |a: &OutputAttempt| {
            tried.push(a.config.sample_rate);
            if a.config.sample_rate == 48_000 { Err("the device did not settle at 48000 Hz".to_string()) } else { Ok(Fake { starts: true }) }
        },
        start_stream,
    );
    let (won, _) = won.expect("the default config opens");
    assert_eq!((won.config.sample_rate, won.format, won.default), (44_100, cpal::SampleFormat::I32, true));
    assert_eq!(won.config.buffer_size, cpal::BufferSize::Fixed(256), "the chosen buffer size still comes first");
    assert_eq!(won.buffer_range, None, "the range reported is the one of the config that opened");
    assert_eq!(tried, vec![48_000, 48_000, 44_100]);
    // A default that is the picked config adds nothing; without a pick the default is all there is.
    assert_eq!(output_attempts(Some(picked), Some(picked), None).len(), 2);
    let only_default = output_attempts(None, Some(default), None);
    assert!(only_default.iter().all(|a| a.default && a.config.sample_rate == 44_100) && only_default.len() == 2);
    // With the device's own buffer known by size (Core Audio), it comes between the chosen size
    // and cpal's default, for the picked config and the default alike.
    let attempts = output_attempts(Some(picked), Some(default), Some(512));
    let summary: Vec<_> = attempts.iter().map(|a| (a.config.sample_rate, a.config.buffer_size, a.default)).collect();
    assert_eq!(
        summary,
        vec![
            (48_000, cpal::BufferSize::Fixed(256), false),
            (48_000, cpal::BufferSize::Fixed(512), false),
            (48_000, cpal::BufferSize::Default, false),
            (44_100, cpal::BufferSize::Fixed(256), true),
            (44_100, cpal::BufferSize::Fixed(512), true),
            (44_100, cpal::BufferSize::Default, true),
        ]
    );
    let reported: Vec<_> = attempts.iter().map(|a| a.reported().buffer_size).collect();
    let (asked, default_buffer) = (cpal::BufferSize::Fixed(256), cpal::BufferSize::Default);
    assert_eq!(reported, [asked, default_buffer, default_buffer, asked, default_buffer, default_buffer]);
    // Asked for the default: the device's own size by number first, reported as the default.
    let asked_default = (config(48_000, 30, cpal::BufferSize::Default), cpal::SampleFormat::F32, None);
    let attempts = output_attempts(Some(asked_default), None, Some(512));
    let tried: Vec<_> = attempts.iter().map(|a| (a.config.buffer_size, a.reported().buffer_size)).collect();
    assert_eq!(tried, [(cpal::BufferSize::Fixed(512), cpal::BufferSize::Default), (cpal::BufferSize::Default, cpal::BufferSize::Default)]);
}

/// The device's own buffer is read at the picked rate, which a Core Audio device was just switched
/// to (a probe at the default configuration's rate would switch it back), with the first fixed
/// size of either configuration as the size asked for.
#[test]
fn the_buffer_probe_runs_at_the_picked_rate() {
    let config = |rate, buffer| cpal::StreamConfig { channels: 2, sample_rate: rate, buffer_size: buffer };
    let picked = (config(48_000, cpal::BufferSize::Default), cpal::SampleFormat::F32, None);
    let default = (config(44_100, cpal::BufferSize::Fixed(256)), cpal::SampleFormat::I32, None);
    let (probe, format, want) = probe_config(Some(picked), Some(default)).unwrap();
    assert_eq!((probe.sample_rate, format, want), (48_000, cpal::SampleFormat::F32, cpal::BufferSize::Fixed(256)));
    let (probe, _, want) = probe_config(None, Some(default)).unwrap();
    assert_eq!((probe.sample_rate, want), (44_100, cpal::BufferSize::Fixed(256)));
    let (_, _, want) = probe_config(Some(picked), None).unwrap();
    assert_eq!(want, cpal::BufferSize::Default);
    assert!(probe_config(None, None).is_none());
    // Both fixed: the picked size is the one asked for.
    let picked = (config(48_000, cpal::BufferSize::Fixed(128)), cpal::SampleFormat::F32, None);
    assert_eq!(probe_config(Some(picked), Some(default)).unwrap().2, cpal::BufferSize::Fixed(128));
    // A throwaway gives the device's size only when it set none itself; one at a fixed size has
    // set that size, so nothing is read from it.
    assert_eq!(throwaway_read(true, || Some(512)), Some(512));
    assert_eq!(throwaway_read(false, || panic!("a fixed-size throwaway is not read")), None);
}

/// At a supported rate, a preferred sample format wins over more channels; output stays between stereo and the
/// requested channel cap. A mono-only device takes the default path, and a wider one is left to
/// `pick_wider_output_config`.
#[test]
fn output_config_prefers_format_over_channels_and_needs_stereo_within_the_cap() {
    let configs = [range(8, 44_100, 48_000, cpal::SampleFormat::I16), range(2, 44_100, 48_000, cpal::SampleFormat::F32)];
    let (config, _, format) = pick_output_config(&configs, &[48_000], 8).unwrap();
    assert_eq!((config.channels, format), (2, cpal::SampleFormat::F32), "a preferred format wins over more channels");
    let (config, _, _) = pick_output_config(&configs, &[48_000], 2).unwrap();
    assert_eq!(config.channels, 2, "the channel cap applies");
    let mono = [range(1, 44_100, 48_000, cpal::SampleFormat::F32)];
    assert!(pick_output_config(&mono, &[48_000], 8).is_none(), "a mono-only device takes the default config path");
    let surround = [range(6, 44_100, 48_000, cpal::SampleFormat::F32)];
    assert!(pick_output_config(&surround, &[48_000], 2).is_none(), "a wider device is not narrowed here");
    assert_eq!(pick_output_config(&surround, &[48_000], 6).map(|(c, _, _)| c.channels), Some(6));
}

#[test]
fn output_config_can_use_the_full_device_width() {
    let configs = [range(2, 48_000, 48_000, cpal::SampleFormat::I32), range(10, 48_000, 48_000, cpal::SampleFormat::I32)];
    let (config, _, _) = pick_output_config(&configs, &[48_000], soundcraft_mix::MAX_HARDWARE_CHANNELS as u16).unwrap();
    assert_eq!(config.channels, 10);
}

#[test]
fn core_audio_opens_every_interface_output() {
    // An interface that offers a stereo configuration besides its full width: named paths on
    // outputs 3 and up need the full width. (A device offering only its full width opens all of
    // its outputs at the chosen rate; see `a_widened_output_opens_at_the_chosen_rate`.)
    use crate::stream::output_width;
    let interface = [range(2, 44_100, 192_000, cpal::SampleFormat::F32), range(30, 44_100, 192_000, cpal::SampleFormat::F32)];
    let opened = |host: &str| pick_output_config(&interface, &[48_000], output_width(host, 2)).map(|(c, _, _)| c.channels);
    assert_eq!(opened("CoreAudio"), Some(30), "named paths on outputs 3-30 need the whole device");
    let builtin = [range(2, 44_100, 96_000, cpal::SampleFormat::F32)];
    assert_eq!(pick_output_config(&builtin, &[48_000], output_width("CoreAudio", 2)).map(|(c, _, _)| c.channels), Some(2));
    // WASAPI lists an interface's pairs as separate devices, and a desktop output may upmix:
    // only the main mix's width opens there.
    for host in ["WASAPI", "ALSA", "JACK", "PulseAudio"] {
        assert_eq!(output_width(host, 2), 2, "{host}");
    }
}

/// An interface that lists only its full width (an RME Fireface UFX lists one 30-channel configuration per rate range
/// under Core Audio) opens all of it at the chosen rate, and so does one that lists a stereo configuration besides.
/// `settle_rate_switch` switches the device first, so the late rate report doesn't end the stream.
#[test]
fn a_widened_output_opens_at_the_chosen_rate() {
    use crate::stream::output_width;
    let ufx = [
        range(30, 44_100, 48_000, cpal::SampleFormat::F32),
        range(30, 88_200, 96_000, cpal::SampleFormat::F32),
        range(30, 176_400, 192_000, cpal::SampleFormat::F32),
    ];
    let open = |host: &str, configs: &[cpal::SupportedStreamConfigRange], rates: &[u32]| {
        let picked = pick_output_config(configs, rates, output_width(host, 2)).or_else(|| pick_wider_output_config(configs, rates));
        picked.map(|(c, _, _)| (c.channels, c.sample_rate))
    };
    for host in ["CoreAudio", "WASAPI"] {
        assert_eq!(open(host, &ufx, &[96_000, 44_100]), Some((30, 96_000)), "{host}");
        assert_eq!(open(host, &ufx, &[22_050, 44_100]), Some((30, 44_100)), "{host}: the session's rate next");
        assert_eq!(open(host, &ufx, &[22_050]), None, "{host}: the device's default");
    }
    let builtin = [range(2, 44_100, 96_000, cpal::SampleFormat::F32)];
    assert_eq!(open("CoreAudio", &builtin, &[96_000]), Some((2, 96_000)));
    let both = [range(2, 44_100, 192_000, cpal::SampleFormat::F32), range(30, 44_100, 192_000, cpal::SampleFormat::F32)];
    assert_eq!(open("CoreAudio", &both, &[96_000]), Some((30, 96_000)));
    assert_eq!(open("WASAPI", &both, &[96_000]), Some((2, 96_000)), "no wider than the mix where it needn't be");
}

#[test]
fn no_config_that_starts_yields_none_so_the_caller_falls_back_to_a_silent_clock() {
    let mut tried = 0;
    let won = first_started(
        [1u32, 2],
        |_| {
            tried += 1;
            Ok::<_, String>(Fake { starts: false })
        },
        start_stream,
    );
    assert!(won.is_none());
    assert_eq!(tried, 2);
}

/// #540: ALSA's `default` cannot be configured (its PulseAudio server refuses), so the next
/// candidate (PipeWire) plays instead of the silent clock.
#[test]
fn a_default_that_will_not_open_falls_through_to_the_next_output() {
    let won = first_working(
        ["default", "pipewire"],
        |d| if *d == "default" { Err("Connection refused (111)".to_string()) } else { Ok(48_000) },
        |_, rate| Some(*rate),
    );
    assert_eq!(won, Ok((1, "pipewire", 48_000, 48_000)));
}

/// A device that configures but whose streams will not start is passed over too.
#[test]
fn a_device_whose_stream_will_not_start_falls_through() {
    let won = first_working(["default", "sysdefault:CARD=PCH"], |_| Ok(()), |d, ()| (*d != "default").then_some(()));
    assert_eq!(won.map(|(i, d, ..)| (i, d)), Ok((1, "sysdefault:CARD=PCH")));
}

/// When the first output works, the fallbacks are never listed (they come from a lazy iterator).
#[test]
fn a_working_first_output_never_lists_the_fallbacks() {
    let listed = std::cell::Cell::new(false);
    let fallbacks = std::iter::once_with(|| {
        listed.set(true);
        vec!["pipewire"]
    })
    .flatten();
    let won = first_working(std::iter::once("default").chain(fallbacks), |_| Ok(()), |_, ()| Some(()));
    assert_eq!(won.map(|(i, d, ..)| (i, d)), Ok((0, "default")));
    assert!(!listed.get());
}

/// When nothing works the caller gets the first output's reason (the real cause, not a
/// fallback's), and whether any output got as far as a configuration.
#[test]
fn when_nothing_works_the_first_reason_is_kept() {
    let none = first_working(["default", "pipewire"], |d| Err::<(), _>(format!("{d} failed")), |_, ()| Some(()));
    assert_eq!(none.map(|(i, ..)| i), Err(NoneWorked { configured: false, first_error: Some("default failed".into()) }));
    let none = first_working(["default", "pipewire"], |_| Ok(()), |_, ()| None::<()>);
    assert_eq!(none.map(|(i, ..)| i), Err(NoneWorked { configured: true, first_error: None }));
    let none = first_working(std::iter::empty::<&str>(), |_| Ok(()), |_, ()| Some(()));
    assert_eq!(none.map(|(i, ..)| i), Err(NoneWorked { configured: false, first_error: None }));
}

/// Recording (#540): the default input refuses and PipeWire records instead.
#[test]
fn a_default_input_that_will_not_open_records_from_the_next() {
    let won = first_open(
        ["default", "pipewire"],
        |d| if *d == "default" { Err("Connection refused (111)".to_string()) } else { Ok(()) },
        |d, ()| Ok(*d),
        "no audio input device",
    );
    assert_eq!(won, Ok((1, "pipewire", "pipewire")));
}

/// When nothing opens, the error the user sees is the first device's, whether it failed to
/// configure or configured and failed to start, never a fallback's; with no device, `none`.
#[test]
fn when_no_input_opens_the_first_devices_reason_is_shown() {
    let configure = |d: &&str| if *d == "default" { Err("Connection refused (111)".to_string()) } else { Ok(()) };
    let busy = |d: &&str, _: &()| Err::<(), _>(format!("{d} busy"));
    assert_eq!(first_open(["default", "pipewire"], configure, busy, "none"), Err("Connection refused (111)".into()));
    assert_eq!(first_open(["default", "pipewire"], |_| Ok(()), busy, "none"), Err("default busy".into()));
    assert_eq!(first_open(std::iter::empty::<&str>(), |_| Ok(()), busy, "no audio input device"), Err("no audio input device".into()));
    // The first device configures but a fallback fails to start: still the first device's reason.
    let only_default_configures = |d: &&str| if *d == "default" { Ok(()) } else { Err(format!("{d} unsupported")) };
    assert_eq!(first_open(["default", "pipewire"], only_default_configures, busy, "none"), Err("default busy".into()));
}

#[test]
fn reusable_meter_snapshot_updates_and_drops_stale_tracks() {
    let keep = TrackId(1);
    let stale = TrackId(2);
    let mut source = MeterSnapshot::default();
    let late = soundcraft_mix::Late { fader: 480, ..Default::default() };
    source.tracks.insert(keep, StripMeter { peak: [0.5, 0.25], peaks: vec![0.5, 0.25], gain_reduction_db: 3.0, late, ..StripMeter::default() });
    source.main.peaks = vec![0.75, 0.5];
    let mut out = MeterSnapshot::default();
    out.tracks.insert(stale, StripMeter::default());
    copy_meter_snapshot(&source, &mut out);
    assert_eq!(out.tracks.len(), 1);
    assert_eq!(out.tracks[&keep], source.tracks[&keep]);
    assert_eq!(out.main, source.main);
}

/// A mono track playing a quiet signal with one short spike in the block starting at
/// `spike_at`, and an audio thread ready to play it.
pub(crate) fn spike_session(spike_at: usize) -> (Arc<Shared>, AudioState, Sender<Cmd>, TrackId) {
    use soundcraft_model::{ChannelFormat, Clip, SourceAudio, SourceId, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut x = vec![0.01f32; 48_000];
    x[spike_at..spike_at + 32].fill(0.9);
    s.pool.insert(SourceId(5), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![x] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "x", SourceId(5), 0, 0, 48_000));
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, channel().0);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    (shared, st, tx, t)
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn the_callback_publishes_system_delay_only_while_delay_compensation_is_enabled() {
    use crate::sync_clock::{CallbackMetrics, DeviceTiming, Publisher, View};
    use std::time::{Duration, Instant};
    let (_, mut state, tx, _) = spike_session(0);
    let view = View::default();
    let metrics = Arc::new(CallbackMetrics::default());
    tx.send(Cmd::Clock(Some(Publisher::new(view.clone(), metrics.clone())))).unwrap();
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::CutTails).unwrap();
    // Between renders the mixer retains its last measured plug-in latency.
    state.mix.latency = 4800;
    let start = Instant::now();
    for (iteration, enabled) in [true, false].into_iter().enumerate() {
        let mut session = state.session.source().clone();
        session.edit.delay_compensation = enabled;
        state.session = soundcraft_mix::PreparedSendSession::owned(Arc::new(session));
        let now = start + Duration::from_secs(iteration as u64);
        state.device_timing = Some(DeviceTiming::new(now, Some(Duration::ZERO), 0));
        state.fill(&mut [0.; 128], 2);
        let (block, _) = view.lock().unwrap().read(now, false, 0);
        let expected = if enabled { 4800 } else { 0 };
        assert_eq!(block.unwrap().system_delay_samples, expected);
        assert_eq!(view.lock().unwrap().mixer_delay().unwrap().1, expected);
    }
}

/// Hand `session` over as the app does while it plays.
fn publish(side: &mut Side, tx: &Sender<Cmd>, session: soundcraft_model::Session) {
    assert!(side.publish_session(tx, Arc::new(session), &StateGenerations::new(), None, &mut |_, read| read()));
}

#[test]
fn main_mix_falls_back_to_first_channels_on_a_narrow_device() {
    let (_, mut audio, tx, _) = spike_session(0);
    let mut side = Side::new(48_000.0, channel().1);
    let mut session = (**audio.session).clone();
    session.outputs[0].first_channel = 2;
    publish(&mut side, &tx, session);
    let mut stereo = [0.0; 2 * 32];
    audio.fill(&mut stereo, 2);
    assert!(stereo.iter().all(|sample| *sample > 0.0));

    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut wide = [0.0; 10 * 32];
    audio.fill(&mut wide, 10);
    assert!(
        wide.as_chunks::<10>()
            .0
            .iter()
            .all(|frame| { frame[..2].iter().chain(&frame[4..]).all(|sample| *sample == 0.0) && frame[2..4].iter().all(|sample| *sample > 0.0) })
    );
}

#[test]
fn named_output_uses_its_physical_channel_and_remaps_on_session_edit() {
    use soundcraft_model::{ChannelFormat, OutputPath, Route};
    let (_, mut audio, tx, track) = spike_session(0);
    let mut side = Side::new(48_000.0, channel().1);
    audio.set_hardware_channels(10);
    let mut session = (**audio.session).clone();
    session.outputs.push(OutputPath { name: "Cue".into(), first_channel: 9, format: ChannelFormat::Mono });
    session.track_mut(track).unwrap().mixer.output = Route::Hardware("Cue".into());
    publish(&mut side, &tx, session.clone());
    let mut frames = [0.0; 10 * 32];
    audio.fill(&mut frames, 10);
    assert!(frames.as_chunks::<10>().0.iter().all(|frame| frame[..9].iter().all(|sample| *sample == 0.0) && frame[9] > 0.5));

    session.outputs[1].first_channel = 3;
    publish(&mut side, &tx, session.clone());
    audio.fill(&mut frames, 10);
    assert!(frames.as_chunks::<10>().0.iter().all(|frame| frame[3] > 0.0 && frame[9] == 0.0));

    session.outputs[1].first_channel = 9;
    session.outputs[1].format = ChannelFormat::Stereo;
    publish(&mut side, &tx, session);
    audio.fill(&mut frames, 10);
    assert!(frames.iter().all(|sample| *sample == 0.0), "a path that does not fit must not play on the wrong port");
}

/// The AFL/PFL listen bus reaches the meter snapshot the UI and agents read, on its path's channels.
#[test]
fn the_listen_bus_is_metered_in_the_snapshot() {
    use soundcraft_model::{ChannelFormat, OutputPath};
    let (shared, mut audio, tx, track) = spike_session(0);
    let mut side = Side::new(48_000.0, channel().1);
    audio.set_hardware_channels(4);
    let mut session = (**audio.session).clone();
    session.outputs.push(OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
    session.edit.flags.insert(format!("{}=Phones", soundcraft_mix::AFL_PFL_PATH_KEY));
    session.edit.solo_mode = "afl".into();
    publish(&mut side, &tx, session.clone());
    let mut frames = [0.0; 4 * 512];
    let mut ui = MeterSnapshot::default();
    audio.fill(&mut frames, 4);
    take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui);
    assert!(ui.listen.iter().all(|p| *p == 0.0), "nothing soloed, nothing listened");
    session.track_mut(track).unwrap().mixer.solo = true;
    publish(&mut side, &tx, session);
    for _ in 0..4 {
        audio.fill(&mut frames, 4);
    }
    assert!(take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui));
    assert!(ui.listen[0] > 0.005 && ui.listen[1] > 0.005, "{:?}", &ui.listen[..2]);
}

/// Outputs on further devices leave the main mix as the main device plays it: folded to what that
/// device has, and on it even when the main path names outputs of another device.
#[test]
fn further_outputs_do_not_change_what_the_main_device_plays() {
    use soundcraft_model::ChannelFormat;
    for (main, format, first) in [(2, ChannelFormat::Surround51, 0), (1, ChannelFormat::Stereo, 0), (2, ChannelFormat::Stereo, 2)] {
        let play = |channels: usize| {
            let (_, mut audio, tx, _) = spike_session(0);
            let mut side = Side::new(48_000.0, channel().1);
            audio.set_outputs(channels, main);
            let mut session = (**audio.session).clone();
            session.outputs[0].format = format;
            session.outputs[0].first_channel = first;
            publish(&mut side, &tx, session);
            tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
            let mut out = vec![0.0; channels * 64];
            audio.fill(&mut out, channels);
            out
        };
        let (alone, more) = (play(main), play(main + 4));
        assert!(alone.iter().any(|x| *x != 0.0));
        for (alone, more) in alone.chunks(main).zip(more.chunks(main + 4)) {
            assert_eq!(alone, &more[..main]);
            assert!(more[main..].iter().all(|x| *x == 0.0), "{main} {format:?} {first}: {more:?}");
        }
    }
}

#[test]
fn a_rate_change_keeps_named_outputs_in_step_with_the_main_mix() {
    use soundcraft_model::{ChannelFormat, Clip, OutputPath, Route, SourceAudio, SourceId, TrackKind};
    let (shared, audio, _, track) = spike_session(0);
    let (tx, rx) = channel();
    let mut side = Side::new(48_000.0, channel().1);
    // A device rate unlike the session's leaves part of a rendered block unread after a callback.
    let mut audio = AudioState::new(rx, shared, Arc::clone(&audio.session), 44_100.0, channel().0);
    audio.set_hardware_channels(10);
    let mut session = (**audio.session).clone();
    // One spike before the rate change and one after it, on a track routed to the main mix and
    // on one routed to the named output.
    let mut x = vec![0.01f32; 48_000];
    x[200..232].fill(0.9);
    x[800..832].fill(0.9);
    session.pool.insert(SourceId(5), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![x] })));
    session.outputs.push(OutputPath { name: "Cue".into(), first_channel: 9, format: ChannelFormat::Mono });
    session.track_mut(track).unwrap().mixer.output = Route::Hardware("Cue".into());
    let main = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let id = session.new_clip_id();
    session.track_mut(main).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "x", SourceId(5), 0, 0, 48_000));
    publish(&mut side, &tx, session.clone());
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let spike = |frames: &[f32], channel: usize| frames.as_chunks::<10>().0.iter().position(|frame| frame[channel] > 0.3);
    let mut frames = [0.0; 10 * 512];
    audio.fill(&mut frames, 10);
    assert!(spike(&frames, 9).is_some());
    assert_eq!(spike(&frames, 0), spike(&frames, 9), "before the change");
    session.sample_rate = soundcraft_time::SampleRate::new(44_100).unwrap();
    publish(&mut side, &tx, session);
    audio.fill(&mut frames, 10);
    assert!(frames.as_chunks::<10>().0.iter().all(|frame| frame[9] > 0.0), "the named output plays from the first frame after the change");
    assert!(spike(&frames, 9).is_some());
    assert_eq!(spike(&frames, 0), spike(&frames, 9), "after the change");
}

#[test]
fn each_of_ten_named_paths_reaches_only_its_assigned_output() {
    use soundcraft_model::{ChannelFormat, OutputPath, Route};
    let (_, mut audio, tx, track) = spike_session(0);
    let mut side = Side::new(48_000.0, channel().1);
    audio.set_hardware_channels(10);
    let mut session = (**audio.session).clone();
    for channel in 0..10 {
        session.outputs.push(OutputPath { name: format!("USB {}", channel + 1), first_channel: channel, format: ChannelFormat::Mono });
    }
    for channel in 0..10 {
        session.track_mut(track).unwrap().mixer.output = Route::Hardware(format!("USB {}", channel + 1));
        publish(&mut side, &tx, session.clone());
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        let mut frames = [0.0; 10 * 32];
        audio.fill(&mut frames, 10);
        assert!(
            frames
                .as_chunks::<10>()
                .0
                .iter()
                .all(|frame| { frame.iter().enumerate().all(|(index, &sample)| if index == channel { sample > 0.5 } else { sample == 0.0 }) })
        );
    }
}

#[test]
fn a_wider_main_mix_leaves_the_named_outputs_playing() {
    use soundcraft_model::{ChannelFormat, OutputPath, Route};
    let (_, mut audio, tx, track) = spike_session(0);
    let mut side = Side::new(48_000.0, channel().1);
    audio.set_hardware_channels(10);
    let mut session = (**audio.session).clone();
    session.outputs.push(OutputPath { name: "Cue".into(), first_channel: 9, format: ChannelFormat::Mono });
    session.track_mut(track).unwrap().mixer.output = Route::Hardware("Cue".into());
    publish(&mut side, &tx, session.clone());
    let mut frames = [0.0; 10 * 32];
    audio.fill(&mut frames, 10);
    let stereo = session.main_format();
    session.outputs[0].format = ChannelFormat::Surround51;
    assert_ne!(session.main_format(), stereo);
    publish(&mut side, &tx, session);
    audio.fill(&mut frames, 10);
    assert!(frames.as_chunks::<10>().0.iter().all(|frame| frame[9] > 0.0));
}

#[test]
fn recording_clock_arms_once_only_when_play_starts_with_recording_on() {
    let (_, mut audio, tx, _) = spike_session(0);
    let mut out = [0.0; 64];
    audio.fill(&mut out, 2);
    assert!(!audio.started_now);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    audio.fill(&mut out, 2);
    assert!(audio.started_now);
    audio.fill(&mut out, 2);
    assert!(!audio.started_now);
}

#[test]
fn a_spike_in_one_block_among_quiet_ones_reaches_the_ui() {
    // Eight 512-frame blocks per callback, as between two UI polls; the spike is in the 3rd.
    let (shared, mut st, _tx, t) = spike_session(2 * 512 + 100);
    let mut out = vec![0.0f32; 2 * 8 * 512];
    st.fill(&mut out, 2);
    // The last block alone (what the UI used to see) is quiet.
    assert!(st.mix.meters[&t].peak[0] < 0.05);
    let mut ui = MeterSnapshot::default();
    assert!(take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui), "new blocks arrived");
    assert!(ui.tracks[&t].peak[0] > 0.85, "{:?}", ui.tracks[&t]);
    assert!(ui.tracks[&t].peaks[0] > 0.85);
    assert!(ui.main.peak[0] > 0.5 && ui.main.peaks.iter().all(|p| *p > 0.5), "{:?}", ui.main);
    // Taking starts a new period: the next quiet blocks read quiet.
    st.fill(&mut out, 2);
    assert!(take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui));
    assert!(ui.tracks[&t].peak[0] < 0.05 && ui.main.peak[0] < 0.05);
    // No block since the last take: the reading stays rather than dropping to silence, and the
    // reader is told, so it can clear readings that stay stale (the device stopped calling back).
    assert!(!take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui));
    assert!(ui.tracks[&t].peak[0] > 0.005);
    ui.clear_levels();
    assert!(ui.tracks[&t].peak[0] == 0.0 && ui.main.peak[0] == 0.0 && ui.tracks[&t].peaks.len() == 1, "{:?}", ui.tracks[&t]);
}

#[test]
fn a_spike_rendered_while_the_ui_holds_the_meters_arrives_later() {
    let (shared, mut st, _tx, t) = spike_session(100);
    let mut out = vec![0.0f32; 2 * 512];
    {
        let _held = shared.meters.lock().unwrap();
        st.fill(&mut out, 2);
    }
    st.fill(&mut out, 2);
    let mut ui = MeterSnapshot::default();
    take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui);
    assert!(ui.tracks[&t].peak[0] > 0.85, "{:?}", ui.tracks[&t]);
}

/// A second of a 1 kHz tone at -20 dBFS on a mono track panned to the centre, and an audio thread
/// ready to play it.
fn tone_session() -> (Arc<Shared>, AudioState, Sender<Cmd>) {
    use soundcraft_model::{ChannelFormat, Clip, SourceAudio, SourceId, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let x: Vec<f32> = (0..96_000).map(|i| 0.1 * (std::f32::consts::TAU * 1_000.0 * i as f32 / 48_000.0).sin()).collect();
    s.pool.insert(SourceId(6), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![x] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(6), 0, 0, 96_000));
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, channel().0);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    (shared, st, tx)
}

#[test]
fn loudness_of_the_main_mix_reaches_the_ui_and_outlives_takes_and_stops() {
    let (shared, mut st, tx) = tone_session();
    assert_eq!(shared.meters.lock().unwrap().loudness, Loudness::default(), "nothing measured before the first block");
    let mut out = vec![0.0f32; 2 * 512];
    // One second.
    for _ in 0..94 {
        st.fill(&mut out, 2);
    }
    let mut ui = MeterSnapshot::default();
    assert!(take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui));
    let l = ui.loudness;
    assert!(l.momentary_lufs > -40.0 && l.momentary_lufs < -10.0, "{l:?}");
    assert!((l.integrated_lufs - l.momentary_lufs).abs() < 0.5 && (l.short_term_lufs - l.momentary_lufs).abs() < 0.5, "a steady tone: {l:?}");
    assert!(l.true_peak_db > -30.0 && l.true_peak_db < -15.0 && l.max_momentary_lufs >= l.momentary_lufs, "{l:?}");
    // A take starts the peaks again, not the loudness.
    assert_eq!(shared.meters.lock().unwrap().loudness, l);
    // Stopping zeroes the peaks; the programme's loudness stays to be read.
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    assert!(take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui));
    assert_eq!(ui.main.peak, [0.0; 2]);
    assert_eq!((ui.loudness.integrated_lufs, ui.loudness.true_peak_db), (l.integrated_lufs, l.true_peak_db));
    assert_eq!((ui.loudness.max_momentary_lufs, ui.loudness.measured_secs), (l.max_momentary_lufs, l.measured_secs));
    // Momentary and short-term say how loud it is now: with nothing playing, nothing is measured.
    assert_eq!((ui.loudness.momentary_lufs, ui.loudness.short_term_lufs), (soundcraft_dsp::MIN_DB, soundcraft_dsp::MIN_DB));
    // 94 blocks of 512 frames at 48 kHz.
    assert!((l.measured_secs - 94.0 * 512.0 / 48_000.0).abs() < 1e-9, "{l:?}");
    // Playing on adds to the same measurement.
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    for _ in 0..47 {
        st.fill(&mut out, 2);
    }
    let more = shared.meters.lock().unwrap().loudness;
    assert!((more.integrated_lufs - l.integrated_lufs).abs() < 0.2 && more.true_peak_db >= l.true_peak_db, "{more:?} after {l:?}");
}

/// A session at another sample rate is another programme on a new mix engine: the old reading does not stay on
/// screen while stopped.
#[test]
fn a_session_at_another_rate_clears_the_loudness_shown_while_stopped() {
    let (shared, mut st, tx) = tone_session();
    let mut out = vec![0.0f32; 2 * 512];
    for _ in 0..94 {
        st.fill(&mut out, 2);
    }
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    assert!(shared.meters.lock().unwrap().loudness.integrated_lufs > -40.0);
    let other = soundcraft_model::Session { sample_rate: soundcraft_time::SampleRate::new(44_100).unwrap(), ..Default::default() };
    tx.send(Cmd::Session(Arc::new(other), Vec::new(), None)).unwrap();
    st.fill(&mut out, 2);
    assert_eq!(shared.meters.lock().unwrap().loudness, Loudness::default());
}

#[test]
fn resetting_the_loudness_shows_at_once_even_while_stopped() {
    let (shared, mut st, tx) = tone_session();
    let mut out = vec![0.0f32; 2 * 512];
    for _ in 0..94 {
        st.fill(&mut out, 2);
    }
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    let mut ui = MeterSnapshot::default();
    take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui);
    assert!(ui.loudness.integrated_lufs > -40.0);
    tx.send(Cmd::ResetLoudness).unwrap();
    st.fill(&mut out, 2);
    assert!(take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui), "the UI is told");
    assert_eq!(ui.loudness, Loudness::default());
    // The next pass starts from nothing: half a second is one momentary window and no more.
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    for _ in 0..47 {
        st.fill(&mut out, 2);
    }
    let l = shared.meters.lock().unwrap().loudness;
    assert!(l.momentary_lufs > -40.0 && l.integrated_lufs > -40.0, "{l:?}");
}

/// A reading taken after a reset was asked for is never the old programme's, also when the audio
/// callback has not got to the request yet (what `Player::reset_loudness` and `Player::loudness`
/// do, without a device).
#[test]
fn a_loudness_read_right_after_a_reset_is_not_the_old_reading() {
    let (shared, mut st, tx) = tone_session();
    let mut out = vec![0.0f32; 2 * 512];
    for _ in 0..94 {
        st.fill(&mut out, 2);
    }
    assert!(shared.meters.lock().unwrap().shown_loudness().integrated_lufs > -40.0);
    // Asked for; the callback has not run since.
    shared.meters.lock().unwrap().loudness_resets_asked += 1;
    tx.send(Cmd::ResetLoudness).unwrap();
    assert!(shared.meters.lock().unwrap().loudness.integrated_lufs > -40.0, "the callback's last word is still the old reading");
    assert_eq!(shared.meters.lock().unwrap().shown_loudness(), Loudness::default());
    let mut ui = MeterSnapshot::default();
    assert!(take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui));
    assert_eq!(ui.loudness, Loudness::default(), "nor does the window get it");
    // The callback answers, and what it measures from then on is shown again.
    for _ in 0..47 {
        st.fill(&mut out, 2);
    }
    let shown = shared.meters.lock().unwrap().shown_loudness();
    assert!(shown.momentary_lufs > -40.0, "{shown:?}");
    assert_eq!(shown, shared.meters.lock().unwrap().loudness);
}

#[test]
fn the_metronome_is_not_part_of_the_measured_loudness() {
    let measure = |click: bool| {
        let (shared, mut st, tx) = tone_session();
        let mut s = st.session.source().clone();
        s.edit.click = click;
        tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
        let mut out = vec![0.0f32; 2 * 512];
        let mut peak = 0.0f32;
        for _ in 0..94 {
            st.fill(&mut out, 2);
            peak = out.iter().fold(peak, |a, b| a.max(b.abs()));
        }
        (shared.meters.lock().unwrap().loudness, peak)
    };
    let (quiet, tone_peak) = measure(false);
    let (clicked, click_peak) = measure(true);
    assert!(click_peak > tone_peak + 0.1, "the click is heard: {click_peak} over {tone_peak}");
    assert_eq!(clicked, quiet);
}

#[test]
fn stopping_zeroes_meters_in_place_and_removed_tracks_are_pruned() {
    let (shared, mut st, tx, t) = spike_session(100);
    let mut out = vec![0.0f32; 2 * 512];
    st.fill(&mut out, 2);
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    {
        let m = shared.meters.lock().unwrap();
        let e = m.tracks.get(&t).expect("kept while stopped, so playing again does not allocate it");
        assert!(e.peak == [0.0; 2] && e.peaks.iter().all(|p| *p == 0.0) && e.peaks.len() == 1, "{e:?}");
        assert!(m.fresh, "the UI sees the silence");
    }
    // The track is deleted: the UI side works out which tracks went and says so.
    let mut side = Side::new(48_000.0, channel().1);
    side.gone_tracks(&st.session);
    let empty = soundcraft_model::Session::default();
    let gone = side.gone_tracks(&empty);
    assert_eq!(gone, vec![t]);
    tx.send(Cmd::Session(Arc::new(empty), Vec::new(), None)).unwrap();
    tx.send(Cmd::Forget(gone)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    assert!(!shared.meters.lock().unwrap().tracks.contains_key(&t));
    assert!(!st.unsent.tracks.contains_key(&t) && !st.mix.meters.contains_key(&t));
}

#[test]
fn a_take_without_new_blocks_still_drops_deleted_tracks() {
    let gone = TrackId(7);
    let mut source = MeterSnapshot::default();
    source.accumulate(&StripMeter::default(), &HashMap::from([(gone, StripMeter::default())]));
    let mut ui = MeterSnapshot::default();
    take_meter_snapshot(&mut source, &mut ui);
    source.forget(&[gone], &mut Vec::new());
    take_meter_snapshot(&mut source, &mut ui);
    assert!(ui.tracks.is_empty());
}

#[test]
fn a_channel_count_change_takes_the_new_stereo_peaks() {
    let mut acc = StripMeter { peak: [0.9, 0.9], peaks: vec![0.9], ..StripMeter::default() };
    acc.accumulate(&StripMeter { peak: [0.9, 0.0], peaks: vec![0.9, 0.0], ..StripMeter::default() });
    assert_eq!(acc.peak, [0.9, 0.0]);
}

/// A plugin's window stays open while the session gets another sample rate, which takes a new engine.
#[test]
fn a_watched_insert_stays_watched_through_a_rate_change() {
    let (_, mut st, tx, track) = spike_session(0);
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = (**st.session).clone();
    s.track_mut(track).unwrap().mixer.inserts[2] = Some(soundcraft_model::Insert::new("gain"));
    tx.send(Cmd::WatchInserts(track, 1 << 2)).unwrap();
    for rate in [48_000, 44_100] {
        s.sample_rate = soundcraft_time::SampleRate::new(rate).unwrap();
        publish(&mut side, &tx, s.clone());
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        st.fill(&mut [0.0; 1024], 2);
        assert!(st.mix.meters[&track].insert_levels[2].before[0] > 0.0, "at {rate}");
    }
}

#[test]
fn gain_reduction_keeps_its_maximum_until_taken() {
    let mut acc = StripMeter::default();
    for gr in [1.0, 9.0, 2.0, f32::NAN] {
        let mut block = StripMeter { peak: [0.1, 0.1], peaks: vec![0.1], gain_reduction_db: gr, ..StripMeter::default() };
        block.insert_gain_reduction_db[2] = gr / 2.0;
        block.insert_least_reduction_db = Some(block.insert_gain_reduction_db);
        block.insert_levels[2].after[1] = gr / 4.0;
        acc.accumulate(&block);
    }
    assert_eq!((acc.gain_reduction_db, acc.insert_gain_reduction_db[2], acc.insert_levels[2].after), (9.0, 4.5, [0.0, 2.25]));
    assert_eq!(acc.insert_least_reduction_db.map(|least| least[2]), Some(0.5), "a gate that opened for one block");
    let mut taken = StripMeter::default();
    taken.copy_from(&acc);
    assert_eq!(taken, acc);
    acc.reset_levels();
    let empty = StripMeter::default();
    assert_eq!(acc.insert_least_reduction_db, None);
    assert_eq!((acc.insert_gain_reduction_db, acc.insert_levels), (empty.insert_gain_reduction_db, empty.insert_levels));
    assert_eq!((acc.gain_reduction_db, acc.peak, acc.peaks.len()), (0.0, [0.0; 2], 1));
}

#[test]
fn a_meter_tells_how_late_the_sound_is_in_the_latest_block() {
    let block = |fader| StripMeter { late: soundcraft_mix::Late { fader, ..Default::default() }, ..StripMeter::default() };
    let mut acc = block(480);
    acc.accumulate(&block(0));
    assert_eq!(acc.late, block(0).late);
}

#[test]
fn a_block_that_panics_goes_silent_and_is_reported_once() {
    let shared = Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(true),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    };
    let fault = Fault::default();
    let mut out = [0.5f32; 8];
    guarded_block(&fault, &shared, &mut out, |o| o.fill(0.25));
    assert_eq!((out, fault.trouble(None)), ([0.25; 8], None));
    guarded_block(&fault, &shared, &mut out, |_| std::panic::panic_any("a bug in the mix"));
    guarded_block(&fault, &shared, &mut out, |o| o.fill(0.25));
    assert_eq!(out, [0.0; 8]);
    assert!(!shared.playing.load(Ordering::Relaxed));
    assert_eq!((fault.trouble(None), fault.trouble(None)), (Some(OutputTrouble::Bug), None));
    assert_eq!(fault.beats.load(Ordering::Relaxed), 3);
}

#[test]
fn sustained_slow_asio_callbacks_request_idle_recovery() {
    // Gaps between successive 256-frame callbacks at 48 kHz, measured after the interface was
    // switched to its USB storage mode.
    let gaps_us = [251415, 250779, 251056, 251436, 250864, 251117, 250825, 250922];
    let mut now = std::time::Instant::now();
    let mut cadence = asio_recovery::Cadence::default();
    cadence.observe(now, 256, 48000);
    let mut requested = false;
    for gap in gaps_us {
        now += std::time::Duration::from_micros(gap);
        requested |= asio_recovery::recovery_due(cadence.observe(now, 256, 48000), false, false, false, None, now);
    }
    assert!(requested, "continuing quarter-second callbacks must request a rebuild when stopped");
}

/// The idle ASIO reopen, like the first open, falls back to the driver's default buffer when the
/// driver back from a mode change refuses the stored fixed size; a default stays the one attempt.
#[test]
fn a_reopen_falls_back_to_the_default_buffer_size() {
    let fixed = cpal::StreamConfig { channels: 2, sample_rate: 48_000, buffer_size: cpal::BufferSize::Fixed(256) };
    let sizes: Vec<_> = asio_recovery::buffer_attempts(fixed).into_iter().map(|c| (c.buffer_size, c.sample_rate, c.channels)).collect();
    assert_eq!(sizes, [(cpal::BufferSize::Fixed(256), 48_000, 2), (cpal::BufferSize::Default, 48_000, 2)]);
    let default = cpal::StreamConfig { buffer_size: cpal::BufferSize::Default, ..fixed };
    assert_eq!(asio_recovery::buffer_attempts(default).len(), 1);
}

#[test]
fn recovery_waits_for_transport_recording_and_retry_deadline() {
    use asio_recovery::recovery_due;
    let now = std::time::Instant::now();
    for (playing, recording, pending) in [(true, false, false), (false, true, false), (true, true, false), (false, false, true)] {
        assert!(!recovery_due(true, playing, recording, pending, None, now));
    }
    assert!(!recovery_due(true, false, false, false, Some(now + std::time::Duration::from_secs(1)), now));
    assert!(recovery_due(true, false, false, false, Some(now), now));
}

/// A zero sample rate (cpal should never report one) is ignored instead of panicking in the
/// callback, outside `guarded_block`.
#[test]
fn a_zero_sample_rate_does_not_panic_the_cadence() {
    use asio_recovery::Cadence;
    let mut now = std::time::Instant::now();
    let mut watch = Cadence::default();
    for _ in 0..6 {
        now += std::time::Duration::from_millis(251);
        assert!(!watch.observe(now, 256, 0));
    }
}

/// A reopened stream that runs slow again is reopened at most `SLOW_REOPEN_LIMIT` times in a row;
/// then the recovery stops once, leaving the device to Reconnect, instead of closing and
/// reopening it every few seconds while idle.
#[test]
fn an_idle_reopen_that_stays_slow_is_left_to_the_user() {
    use asio_recovery::{SLOW_REOPEN_LIMIT, SLOW_REOPEN_WINDOW, SlowReopens, SlowStream};
    use std::time::Duration;
    let mut now = std::time::Instant::now();
    let mut reopens = SlowReopens::default();
    for _ in 0..SLOW_REOPEN_LIMIT {
        assert_eq!(reopens.on_slow(now), SlowStream::Reopen);
        reopens.reopened(now);
        now += Duration::from_secs(4);
    }
    assert_eq!(reopens.on_slow(now), SlowStream::GiveUp, "said once");
    assert_eq!(reopens.on_slow(now), SlowStream::LeftToUser);
    now += SLOW_REOPEN_WINDOW * 10;
    assert_eq!(reopens.on_slow(now), SlowStream::LeftToUser, "until the user reconnects");

    // Reopens far apart are not in a row: the device ran at its rate in between.
    let mut reopens = SlowReopens::default();
    for _ in 0..(SLOW_REOPEN_LIMIT * 3) {
        assert_eq!(reopens.on_slow(now), SlowStream::Reopen);
        reopens.reopened(now);
        now += SLOW_REOPEN_WINDOW;
    }
}

#[test]
fn cadence_ignores_isolated_gaps_and_slow_devices_with_large_buffers() {
    use asio_recovery::Cadence;
    use std::time::{Duration, Instant};
    let mut now = Instant::now();
    let mut watch = Cadence::default();
    for gap in [5, 251, 251, 251, 5, 251, 5, 5] {
        now += Duration::from_millis(gap);
        assert!(!watch.observe(now, 256, 48000));
    }
    let mut watch = Cadence::default();
    for _ in 0..10 {
        now += Duration::from_millis(251);
        assert!(!watch.observe(now, 12000, 48000));
    }
}

#[test]
fn a_lost_or_stalled_device_is_reported_once() {
    let ago = |seen: &mut Option<(u64, std::time::Instant)>| {
        if let Some(s) = seen {
            s.1 = std::time::Instant::now().checked_sub(STALL).unwrap();
        }
    };
    let mut seen = None;
    assert!(!stalled(&mut seen, 5, true));
    ago(&mut seen);
    assert!(stalled(&mut seen, 5, true));
    assert!(!stalled(&mut seen, 6, true), "it asked again");
    ago(&mut seen);
    assert!(!stalled(&mut seen, 6, false), "stopped, so nothing to ask for");
    let stalled = Some(OutputTrouble::Stalled);
    let fault = Fault::default();
    assert!(fault.works());
    assert_eq!(fault.trouble(stalled), stalled);
    assert!(!fault.works() && fault.trouble(stalled).is_none(), "told once, and still stalled");
    fault.beats.fetch_add(1, Ordering::Relaxed);
    assert!(!fault.works(), "stays lost until a reconnect");
    let fault = Fault::default();
    fault.gone.store(true, Ordering::Relaxed);
    assert_eq!((fault.trouble(None), fault.trouble(stalled)), (Some(OutputTrouble::Gone), None));
}

#[test]
fn sporadic_asio_callbacks_after_usb_loss_report_clock_failure_once() {
    let mut seen = None;
    let start = std::time::Instant::now();
    let slow = |seen: &mut _, frames, elapsed, playing| callback::asio_clock_slow(seen, frames, start + elapsed, 48_000, playing);
    assert!(!slow(&mut seen, 0, std::time::Duration::ZERO, true));
    assert!(!slow(&mut seen, 92_160, STALL, true), "normal callback jitter");
    assert!(!slow(&mut seen, 92_416, STALL + std::time::Duration::from_millis(500), true), "wait for a full window");
    assert!(slow(&mut seen, 94_208, STALL * 2, true), "frames keep arriving, but too slowly");
    let fault = Fault::default();
    let failure = Some(OutputTrouble::ClockTooSlow);
    assert_eq!((fault.trouble(failure), fault.trouble(failure)), (failure, None));
    assert!(!slow(&mut seen, 94_208, STALL * 3, false), "reset while transport is idle");
    assert!(!slow(&mut seen, 94_464, STALL * 5, true), "allow the next start a full window");
}

/// The first lost-stream error decides whether the loss is a reset, as on the input.
#[test]
fn the_first_lost_stream_error_decides_whether_it_was_a_reset() {
    let away_then_invalidated = Fault::default();
    away_then_invalidated.note_lost(false);
    away_then_invalidated.note_lost(true);
    assert_eq!(away_then_invalidated.trouble(None), Some(OutputTrouble::Gone));
    assert_eq!(away_then_invalidated.trouble(None), None);

    let invalidated_then_away = Fault::default();
    invalidated_then_away.note_lost(true);
    invalidated_then_away.note_lost(false);
    assert_eq!(invalidated_then_away.trouble(None), Some(OutputTrouble::Reset));
}

/// After the idle recovery gave up, the slow stream stays open: each Play on it is stopped again,
/// and a device lost later is still told.
#[test]
fn a_stall_or_slow_clock_is_reported_again_for_each_play() {
    for clock in [OutputTrouble::Stalled, OutputTrouble::ClockTooSlow] {
        let fault = Fault::default();
        assert_eq!((fault.trouble(Some(clock)), fault.trouble(Some(clock))), (Some(clock), None), "{clock:?} once");
        fault.playing_again();
        assert_eq!(fault.trouble(Some(clock)), Some(clock), "a second Play on the same stream");
        assert_eq!(fault.trouble(Some(clock)), None);
        fault.gone.store(true, Ordering::Release);
        assert_eq!(fault.trouble(None), Some(OutputTrouble::Gone), "after {clock:?}");
        fault.playing_again();
        assert_eq!(fault.trouble(Some(clock)), None, "a lost device is told once, not as {clock:?}");
    }
}

#[test]
fn an_invalidated_stream_on_a_present_device_is_reported_once_as_a_reset() {
    let fault = Fault::default();
    fault.reset.store(true, Ordering::Relaxed);
    assert_eq!(fault.trouble(None), None, "a reset flag alone does not stop the output");
    fault.gone.store(true, Ordering::Release);
    assert_eq!((fault.trouble(None), fault.trouble(Some(OutputTrouble::Stalled))), (Some(OutputTrouble::Reset), None));
}

/// On ASIO a driver can stop calling back (reported as a stall) and then ask for a reset: the
/// reset is still reported once, so the UI reopens the device instead of waiting for Reconnect.
#[test]
fn a_reset_after_a_reported_stall_is_still_reported_once() {
    for earlier in [OutputTrouble::Stalled, OutputTrouble::ClockTooSlow] {
        let fault = Fault::default();
        assert_eq!(fault.trouble(Some(earlier)), Some(earlier));
        fault.reset.store(true, Ordering::Relaxed);
        fault.gone.store(true, Ordering::Release);
        assert_eq!(fault.trouble(None), Some(OutputTrouble::Reset), "after {earlier:?}");
        assert_eq!(fault.trouble(Some(earlier)), None, "once");
    }
}

/// A player on the silent clock, which needs no audio device.
fn silent_player() -> Player {
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    Player::silent_clock(Shared::new(), tx, rx, 48_000, Arc::new(Mutex::new(Side::new(48_000.0, grx))), gtx)
}

#[test]
fn a_lost_output_refuses_play_even_after_the_loss_was_reported() {
    let p = silent_player();
    assert!(!p.lost());
    assert!(p.play(0, None, None));
    assert!(p.is_playing());
    p.stop();
    p.fault.gone.store(true, Ordering::Relaxed);
    assert_eq!(p.trouble(), Some(OutputTrouble::Gone));
    assert_eq!(p.trouble(), None, "reported once");
    assert!(p.lost(), "still lost after it was reported");
    assert!(!p.play(0, None, None), "a lost output does not start");
    assert!(!p.is_playing(), "the transport must not sit at a playhead nothing advances");
}

/// An output that stopped asking for audio (seen on Windows right after a Model 12 replug) is
/// as unusable as a lost one: once the stall is reported, Play is refused until a reconnect,
/// instead of a transport stuck at 0 and a take of nothing.
#[test]
fn a_stalled_output_stays_lost_after_the_stall_was_reported() {
    let fault = Fault::default();
    assert!(!fault.lost());
    assert_eq!(fault.trouble(Some(OutputTrouble::Stalled)), Some(OutputTrouble::Stalled));
    assert!(fault.lost(), "a stalled output cannot play");
    assert_eq!(fault.trouble(None), None, "reported once");
    assert!(fault.lost(), "still lost once the transport stopped and the stall is no longer measured");
}

#[test]
fn a_player_made_lost_or_stalled_for_tests_refuses_play() {
    let session = Arc::new(soundcraft_model::Session::default());
    for stalled in [false, true] {
        let p = Player::lost_for_tests(Arc::clone(&session), "UFX", stalled);
        assert!(p.lost());
        assert!(!p.play(0, None, None));
        assert_eq!(p.device_name, "UFX");
    }
}

#[test]
fn an_output_whose_engine_failed_refuses_play() {
    let p = silent_player();
    let mut out = [0.0f32; 8];
    guarded_block(&p.fault, &p.shared, &mut out, |_| std::panic::panic_any("a bug in the mix"));
    assert!(p.lost());
    assert!(!p.play(0, None, None));
    assert!(!p.is_playing());
}

#[test]
fn underruns_and_late_callbacks_are_counted_until_taken() {
    use std::time::Duration;
    let f = Fault::default();
    let error = |kind| cpal::Error::with_message(kind, "test");
    assert!(f.note_stream_error(&error(cpal::ErrorKind::Xrun)), "an underrun is reported as one");
    f.note_stream_error(&error(cpal::ErrorKind::Xrun));
    // 512 frames at 48 kHz last 10.67 ms.
    f.note_callback(Duration::from_millis(4), 512, 48_000.0);
    f.note_callback(Duration::from_millis(16), 512, 48_000.0);
    f.note_callback(Duration::from_millis(2), 512, 48_000.0);
    let h = f.health();
    assert_eq!(h, AudioHealth { callbacks: 3, xruns: 2, late_callbacks: 1, worst_load: 1.5 });
    assert!(!f.gone.load(Ordering::Relaxed), "an underrun is not a lost device");
    assert_eq!(f.take_health(), h);
    assert_eq!(f.health(), AudioHealth::default());
    assert_eq!(f.dropouts(), 2, "a recording's own count goes on");
    f.note_callback(Duration::from_millis(2), 512, 48_000.0);
    assert_eq!(f.health().callbacks, 1);
    assert!(!f.note_stream_error(&error(cpal::ErrorKind::DeviceNotAvailable)), "a lost device is not an underrun");
    assert!(f.gone.load(Ordering::Relaxed));
}

#[test]
fn audio_state_plays_and_stops_at_end() {
    let s = Arc::new(soundcraft_model::Session::default());
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), s, 48_000.0, channel().0);
    tx.send(Cmd::Play { id: 0, from: 0, end: Some(1000), looped: None }).unwrap();
    let mut out = vec![0.0f32; 4096];
    st.fill(&mut out, 2);
    assert!(shared.position.load(Ordering::Relaxed) >= 1000);
    assert!(!shared.playing.load(Ordering::Relaxed));
}

#[test]
fn short_device_callbacks_render_short_mix_blocks() {
    let s = Arc::new(soundcraft_model::Session::default());
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), s, 48_000.0, channel().0);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2 * 64];
    st.fill(&mut out, 2);
    assert_eq!(shared.position.load(Ordering::Relaxed), 64);
}

fn audio_output_state(format: soundcraft_model::ChannelFormat, channels: Vec<Vec<f32>>) -> AudioState {
    audio_output_state_and_commands(format, channels).0
}

/// [`audio_output_state`], with the sender of its commands.
fn audio_output_state_and_commands(format: soundcraft_model::ChannelFormat, channels: Vec<Vec<f32>>) -> (AudioState, Sender<Cmd>) {
    audio_output_state_with(format, channels, |_| {})
}

/// [`audio_output_state_and_commands`], with the session changed by `setup` first.
fn audio_output_state_with(
    format: soundcraft_model::ChannelFormat,
    channels: Vec<Vec<f32>>,
    setup: impl FnOnce(&mut Session),
) -> (AudioState, Sender<Cmd>) {
    use soundcraft_model::{Clip, SourceAudio, SourceId, TrackKind};
    let mut s = Session::default();
    s.edit.click = false;
    s.outputs[0].format = format;
    let t = s.add_track(TrackKind::Audio, format, None);
    let frames = channels[0].len();
    s.pool.insert(SourceId(5), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "output", SourceId(5), 0, 0, frames as i64));
    setup(&mut s);
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let st = AudioState::new(rx, shared, Arc::new(s), 48_000.0, channel().0);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    (st, tx)
}

/// The UI stops a half-speed pass by sending Stop and only then putting the speed back: the
/// callback that renders at full speed reads the Stop first and publishes no full-speed stamp,
/// so the take is still timed at the speed it was played.
#[test]
fn a_callback_after_a_half_speed_stop_publishes_no_full_speed_stamp() {
    use std::time::{Duration, Instant};
    let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
    st.shared.speed.store(500, Ordering::Relaxed);
    let t0 = Instant::now();
    st.callback_at = Some(t0);
    st.fill(&mut [0.0; 512], 2);
    st.callback_at = Some(t0 + Duration::from_millis(5));
    st.fill(&mut [0.0; 512], 2);
    let before = st.shared.heard.heard_at(64.0, 48_000.0);
    assert_eq!(before.map(|(_, speed)| speed), Some(0.5));
    // `Player::stop`, then `Player::set_speed(1.0)`, as `stop_play` does.
    tx.send(Cmd::Stop).unwrap();
    st.shared.speed.store(1000, Ordering::Release);
    st.callback_at = Some(t0 + Duration::from_millis(10));
    st.fill(&mut [0.0; 512], 2);
    assert_eq!(st.shared.heard.heard_at(64.0, 48_000.0), before, "the half-speed stamps still tell the pass");
}

/// A stream marked lost keeps its last output report for timing (an ASIO driver can report an
/// error and play on): the stamps still include it, as the audio does, so a take they time keeps
/// its device timing; only the shown figures go.
#[test]
fn a_stream_marked_lost_still_stamps_with_its_last_output_report() {
    use std::time::{Duration, Instant};
    let (mut st, _tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
    st.shared.output_latency.lose();
    assert_eq!(st.shared.output_latency.get(), None, "not shown");
    let t0 = Instant::now();
    st.callback_at = Some(t0);
    st.fill(&mut [0.0; 512], 2);
    let (heard, _) = st.shared.heard.heard_at(0.0, 48_000.0).unwrap();
    let lead = heard.at.saturating_duration_since(t0);
    assert!(lead >= Duration::from_micros(6_700) && lead <= Duration::from_micros(6_800), "{lead:?}");
}

/// A record pass begun as a pass starts at `from` (a punch from stop, with `end` its selection's
/// end and post-roll, or none without a selection), and an output that has played on 40
/// callbacks of 256 frames: the state, the command sender, when callback `k` runs, and when the
/// record start `from` was heard (the first fill, 6.75 ms of output latency on).
fn recording_from(from: Samples, end: Option<Samples>) -> (AudioState, Sender<Cmd>, impl Fn(u32) -> std::time::Instant, std::time::Instant) {
    use std::time::{Duration, Instant};
    let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
    // `start_recording` from stop: `Player::set_recording(true)`, then the pass from the record start.
    st.shared.heard.begin_record();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from, end, looped: None }).unwrap();
    let t0 = Instant::now();
    let at = move |k: u32| t0 + Duration::from_micros(u64::from(k) * 16_000 / 3);
    for k in 0..40 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    let heard = at(0) + Duration::from_micros(6_750);
    (st, tx, at, heard)
}

fn near(got: std::time::Instant, want: std::time::Instant) -> bool {
    got.max(want).duration_since(got.min(want)) < std::time::Duration::from_micros(2)
}

/// A PlayFrom while recording (a punch's post-roll, or a take without a selection, which records
/// until Stop) starts a new pass from another position. The take was placed by when its record
/// start would be heard as projected from that pass: a jump of a second or more forward put that
/// a second or more from the capture, and the take was placed without the device timing; a jump
/// back moved the take by the jump. The moment latched as the record pass began does not move.
#[test]
fn a_playfrom_while_recording_does_not_move_when_the_take_start_was_heard() {
    use std::time::Duration;
    // A punch 3-5 s with 0.5 s pre-roll and 2 s post-roll, and a take at 3 s without a selection.
    for (from, end) in [(120_000, Some(336_000)), (144_000, None)] {
        // Forward 2 s, and back 24_576 (0.51 s), from 40 callbacks in (10_240 samples).
        for jump in [96_000, -24_576] {
            let (mut st, tx, at, heard) = recording_from(from, end);
            let target = from + 10_240 + jump;
            tx.send(Cmd::Play { id: 0, from: target, end: None, looped: None }).unwrap();
            for k in 40..60 {
                st.callback_at = Some(at(k));
                st.fill(&mut [0.0; 512], 2);
            }
            let (got, _) = st.shared.heard.take_start_heard(from as f64, 48_000.0, None, None, None).unwrap();
            assert!(near(got.at, heard), "{from} {jump}: {got:?} vs {heard:?}");
            // Projected from the new pass, it would be off by the jump (bar the 20 callbacks since).
            let (projected, _) = st.shared.heard.heard_at(from as f64, 48_000.0).unwrap();
            let off = projected.at.max(heard).duration_since(projected.at.min(heard));
            assert!(off > Duration::from_millis(400), "{from} {jump}: projected only {off:?} off");
        }
    }
}

/// A punch on the fly with no selection, then a PlayFrom and a Locate while it records: the
/// record start, a sample into the pass, is still heard when it was as the pass began.
#[test]
fn a_punch_on_the_fly_keeps_when_its_start_was_heard_through_a_playfrom_and_a_locate() {
    use std::time::{Duration, Instant};
    for (label, jump) in [("PlayFrom", Cmd::Play { id: 0, from: 240_000, end: None, looped: None }), ("Locate", Cmd::Locate(96_000))] {
        let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
        st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
        let t0 = Instant::now();
        let at = |k: u32| t0 + Duration::from_micros(u64::from(k) * 16_000 / 3);
        for k in 0..5 {
            st.callback_at = Some(at(k));
            st.fill(&mut [0.0; 512], 2);
        }
        // `start_recording` while playing: `Player::set_recording(true)`, then the playhead.
        st.shared.heard.begin_record();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        let start = st.shared.position.load(Ordering::Relaxed);
        for k in 5..40 {
            st.callback_at = Some(at(k));
            st.fill(&mut [0.0; 512], 2);
        }
        tx.send(jump).unwrap();
        for k in 40..60 {
            st.callback_at = Some(at(k));
            st.fill(&mut [0.0; 512], 2);
        }
        // The callback after the command outputs sample 1_280 (5 × 256).
        let want = at(5) + Duration::from_micros(6_750) + Duration::from_secs_f64((start - 1_280) as f64 / 48_000.0);
        let (got, _) = st.shared.heard.take_start_heard(start as f64, 48_000.0, None, None, None).unwrap();
        assert!(near(got.at, want), "{label}: {got:?} vs {want:?}");
        let (projected, _) = st.shared.heard.heard_at(start as f64, 48_000.0).unwrap();
        assert!(projected.at.max(want).duration_since(projected.at.min(want)) > Duration::from_millis(400), "{label}: {projected:?}");
    }
}

/// A punch on the fly and a PlayFrom or a Locate read by the same callback: the record start is
/// still heard when the sample it was punched in at would have been, not as the first sample after
/// the jump (2 s on at 48 kHz, which the one-second check alone would not catch at 0.5 s).
#[test]
fn a_punch_and_a_jump_read_by_one_callback_keep_when_the_record_start_was_heard() {
    use std::time::{Duration, Instant};
    for (label, jump) in [("PlayFrom", Cmd::Play { id: 0, from: 120_000, end: None, looped: None }), ("Locate", Cmd::Locate(24_000))] {
        let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
        st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
        let t0 = Instant::now();
        let at = |k: u32| t0 + Duration::from_micros(u64::from(k) * 16_000 / 3);
        for k in 0..5 {
            st.callback_at = Some(at(k));
            st.fill(&mut [0.0; 512], 2);
        }
        // `start_recording` while playing, then the jump, before the next callback reads either.
        st.shared.heard.begin_record();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        let start = st.shared.position.load(Ordering::Relaxed);
        tx.send(jump).unwrap();
        for k in 5..25 {
            st.callback_at = Some(at(k));
            st.fill(&mut [0.0; 512], 2);
        }
        // That callback would have output sample 1_280 (5 × 256), the punch-in point.
        assert_eq!(start, 1_280);
        let want = at(5) + Duration::from_micros(6_750);
        let (got, _) = st.shared.heard.take_start_heard(start as f64, 48_000.0, None, None, None).unwrap();
        assert!(near(got.at, want), "{label}: {got:?} vs {want:?}");
    }
}

/// Loop recording and a punch during loop playback are timed as before: the loop record start is
/// the pass start, stamped exactly, and a punch keeps the round it began in.
#[test]
fn loop_takes_are_timed_by_the_pass_start_and_the_round_they_began_in() {
    use std::time::{Duration, Instant};
    let looped = Range::new(0, 4_800);
    // Loop recording: the pass begins at the loop start, three rounds and more go by.
    let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
    st.shared.heard.begin_record();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(looped) }).unwrap();
    let t0 = Instant::now();
    let at = |k: u32| t0 + Duration::from_micros(u64::from(k) * 16_000 / 3);
    for k in 0..70 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    let want = at(0) + Duration::from_micros(6_750);
    let (got, _) = st.shared.heard.take_start_heard(0.0, 48_000.0, None, None, None).unwrap();
    assert!(near(got.at, want), "{got:?} vs {want:?}");
    assert_eq!(Some(got), st.shared.heard.heard_at(0.0, 48_000.0).map(|(h, _)| h), "as the pass stamp placed it");
    // A punch while the loop plays: as `Player::record_start_heard` placed it.
    let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(looped) }).unwrap();
    for k in 0..5 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    st.shared.heard.begin_record();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    let start = st.shared.position.load(Ordering::Relaxed) as f64;
    for k in 5..70 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    let (latched, _) = st.shared.heard.record_start_heard(start, 48_000.0).unwrap();
    assert_eq!(st.shared.heard.take_start_heard(start, 48_000.0, Some(4_800.0), None, None).map(|(h, _)| h), Some(latched));
}

/// A record start stamped before the output reported a latency is the callback's time alone,
/// and says so: the take is placed without the device timing, even once the stream reports one
/// (a later 10 ms report would time a stamp that lacks those 10 ms). A stamp taken with a report
/// keeps it, even once the stream is lost (the output went away during the take).
#[test]
fn a_record_stamp_keeps_the_output_latency_it_was_taken_with() {
    use std::time::{Duration, Instant};
    let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
    st.shared.heard.begin_record();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let t0 = Instant::now();
    let at = |k: u32| t0 + Duration::from_micros(u64::from(k) * 16_000 / 3);
    st.callback_at = Some(at(0));
    st.fill(&mut [0.0; 512], 2);
    st.shared.output_latency.observe(Some(Duration::from_millis(10)), 480, 48_000);
    for k in 1..5 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    let (heard, latency) = st.shared.heard.take_start_heard(0.0, 48_000.0, None, None, None).unwrap();
    assert_eq!(latency, None, "stamped before any report");
    assert!(near(heard.at, at(0)), "the callback's time alone: {heard:?}");
    // A punch while it plays, stamped with the report, then the output is lost.
    st.shared.heard.begin_record();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    let start = st.shared.position.load(Ordering::Relaxed) as f64;
    for k in 5..10 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    st.shared.output_latency.lose();
    let (_, latency) = st.shared.heard.take_start_heard(start, 48_000.0, None, None, None).unwrap();
    assert_eq!(latency, Some(Duration::from_millis(10)), "the report the stamp was taken with");
}

/// A punch on the fly while a loop plays: the callback after the record command latches when the
/// record start is heard in that round, and later rounds do not move it.
#[test]
fn a_punch_during_loop_playback_keeps_the_round_it_began_in() {
    use std::time::{Duration, Instant};
    let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
    let looped = Range::new(0, 4_800);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(looped) }).unwrap();
    // 256 frames a callback at 48 kHz.
    let t0 = Instant::now();
    let at = |k: u32| t0 + Duration::from_micros(u64::from(k) * 16_000 / 3);
    for k in 0..5 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    // `Player::set_recording(true)`, then the playhead the UI reads as the record start.
    st.shared.heard.begin_record();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    let start = st.shared.position.load(Ordering::Relaxed);
    // Three rounds and more follow.
    for k in 5..70 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    // The callback after the command outputs sample 1_280 (5 × 256).
    let want = at(5) + Duration::from_micros(6_750) + Duration::from_secs_f64((start - 1_280) as f64 / 48_000.0);
    let (heard, speed) = st.shared.heard.record_start_heard(start as f64, 48_000.0).unwrap();
    assert_eq!(speed, 1.0);
    assert!(heard.at.max(want).duration_since(heard.at.min(want)) < Duration::from_micros(2), "{heard:?} vs {want:?}");
    // Projected from the latest callback, the record start falls in a later round.
    let (later, _) = st.shared.heard.heard_at(start as f64, 48_000.0).unwrap();
    assert!(later.at > want + Duration::from_millis(100), "{later:?}");
}

/// A callback that starts where the loop wraps outputs the loop start first, so that is the
/// sample its stamp names, not the loop end.
#[test]
fn a_callback_at_the_loop_end_stamps_the_loop_start() {
    use std::time::{Duration, Instant};
    let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 256, 48_000);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 1_024)) }).unwrap();
    // 256 frames a callback at 48 kHz: four play the whole loop, the fifth starts at its start.
    let t0 = Instant::now();
    let at = |k: u32| t0 + Duration::from_micros(u64::from(k) * 16_000 / 3);
    for k in 0..5 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    let (heard, _) = st.shared.heard.heard_at(128.0, 48_000.0).unwrap();
    let want = at(4) + Duration::from_micros(6_750) + Duration::from_secs_f64(128.0 / 48_000.0);
    assert!(heard.at.max(want).duration_since(heard.at.min(want)) < Duration::from_micros(2), "{heard:?} vs {want:?}");
}

#[test]
fn the_output_callback_notes_when_the_play_start_and_later_samples_are_heard() {
    use std::time::{Duration, Instant};
    let mut st = audio_output_state(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2]);
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
    let t0 = Instant::now();
    // The fill that reads the Play starts 256 frames into its device buffer, whose first frame
    // the stream clock says is heard at 100 s.
    st.callback_at = Some(t0);
    st.playback_clock = Some(100.0);
    st.chunk_offset = 256;
    st.fill(&mut [0.0; 512], 2);
    let heard = |sample: f64| st.shared.heard.heard_at(sample, 48_000.0).unwrap().0;
    let near = |got: Instant, want: Instant| got.max(want).duration_since(got.min(want)) < Duration::from_micros(2);
    let close = |got: Option<f64>, want: f64| got.is_some_and(|g| (g - want).abs() < 2e-6);
    let start = t0 + Duration::from_micros(6_750) + Duration::from_micros(5_333);
    assert!(near(heard(0.0).at, start), "the play start is the callback plus latency plus offset");
    assert!(close(heard(0.0).clock, 100.0 + 256.0 / 48_000.0), "and on the clock, the playback time plus offset");
    // The next callback goes on from sample 256; any sample is projected from it.
    let t1 = t0 + Duration::from_millis(20);
    st.callback_at = Some(t1);
    st.playback_clock = Some(100.02);
    st.chunk_offset = 0;
    st.fill(&mut [0.0; 512], 2);
    let heard = |sample: f64| st.shared.heard.heard_at(sample, 48_000.0).unwrap().0;
    assert!(near(heard(256.0).at, t1 + Duration::from_micros(6_750)));
    assert!(close(heard(256.0).clock, 100.02));
    assert!(near(heard(0.0).at, start), "the pass start stays exact");
    assert!(close(heard(0.0).clock, 100.0 + 256.0 / 48_000.0));
}

/// The built-in Maximizer's latency at 48 kHz (1.5 ms lookahead less one sample).
const MAXIMIZER: usize = 71;

/// Put `count` Maximizers on the inserts of `track`.
fn maximizers(s: &mut Session, track: soundcraft_model::TrackId, count: usize) {
    for slot in s.track_mut(track).unwrap().mixer.inserts.iter_mut().take(count) {
        *slot = Some(soundcraft_model::Insert::new("maximizer"));
    }
}

/// Where the Maximizers of [`heard_with_inserts`] go.
#[derive(Clone, Copy, Debug)]
enum InsertOn {
    /// The track that plays.
    Playing,
    /// Another, empty track with no output.
    Other,
    /// A Master fader.
    Master,
}

/// When the play start (sample 0) is heard, with `count` Maximizers `on` a track and delay
/// compensation `pdc`: the first fill reads the Play at `t0`, with a 6.75 ms output latency
/// and the stream clock at 100 s; the next callbacks go on every 256 frames.
fn heard_with_inserts(on: InsertOn, count: usize, pdc: bool) -> (std::time::Instant, latency::Moment, latency::Moment) {
    use soundcraft_model::{ChannelFormat, Route, TrackKind};
    use std::time::{Duration, Instant};
    let (mut st, _tx) = audio_output_state_with(ChannelFormat::Stereo, vec![vec![0.0; 4_800]; 2], |s| {
        s.edit.delay_compensation = pdc;
        let track = match on {
            InsertOn::Playing => s.tracks[0].id,
            InsertOn::Other => {
                let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
                s.track_mut(t).unwrap().mixer.output = Route::None;
                t
            }
            InsertOn::Master => s.add_track(TrackKind::Master, ChannelFormat::Stereo, None),
        };
        maximizers(s, track, count);
    });
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
    let t0 = Instant::now();
    let at = |k: u32| t0 + Duration::from_micros(u64::from(k) * 16_000 / 3);
    for k in 0..4 {
        st.callback_at = Some(at(k));
        st.playback_clock = Some(100.0 + f64::from(k) * 256.0 / 48_000.0);
        st.fill(&mut [0.0; 512], 2);
    }
    let start = st.shared.heard.heard_at(0.0, 48_000.0).unwrap().0;
    // Projected from the latest callback, which went on from sample 768.
    let later = st.shared.heard.heard_at(768.0, 48_000.0).unwrap().0;
    (t0, start, later)
}

/// With delay compensation on, the main mix is delayed by the compensation (`MixEngine::latency`),
/// so a session sample is heard that much later than the output latency alone says: on the
/// callbacks' time and on the stream clock alike, for the pass start and for a sample projected
/// from a later callback, wherever the latent insert is (the playing track, another track, a
/// Master fader). Without compensation nothing moves: the playing track's or the master's inserts
/// then delay what is heard without the mix knowing, as the device's own latency would.
#[test]
fn a_sample_is_heard_later_by_the_delay_compensation() {
    use std::time::Duration;
    let near = |got: std::time::Instant, want: std::time::Instant| got.max(want).duration_since(got.min(want)) < Duration::from_micros(2);
    let close = |got: Option<f64>, want: f64| got.is_some_and(|g| (g - want).abs() < 2e-6);
    for on in [InsertOn::Playing, InsertOn::Other, InsertOn::Master] {
        for (count, pdc) in [(0, true), (1, true), (2, true), (2, false)] {
            let (t0, start, later) = heard_with_inserts(on, count, pdc);
            let compensated = if pdc { (count * MAXIMIZER) as f64 / 48_000.0 } else { 0.0 };
            let lead = Duration::from_micros(6_750) + Duration::try_from_secs_f64(compensated).unwrap();
            assert!(near(start.at, t0 + lead), "{on:?} {count} pdc {pdc}: play start {start:?}, want t0 + {lead:?}");
            assert!(close(start.clock, 100.0 + compensated), "{on:?} {count} pdc {pdc}: {start:?}");
            let third = t0 + Duration::from_micros(16_000);
            assert!(near(later.at, third + lead), "{on:?} {count} pdc {pdc}: sample 768 {later:?}");
            assert!(close(later.clock, 100.0 + 768.0 / 48_000.0 + compensated), "{on:?} {count} pdc {pdc}: {later:?}");
        }
    }
}

/// A record start latched with the compensation of its pass keeps it when an insert is added
/// later in the pass (a take already begun is placed by what was heard when it began), while a
/// sample projected from the latest callback takes the new compensation.
#[test]
fn a_record_stamp_keeps_the_delay_compensation_it_was_taken_with() {
    use soundcraft_model::ChannelFormat;
    use std::time::{Duration, Instant};
    let (mut st, tx) = audio_output_state_with(ChannelFormat::Stereo, vec![vec![0.0; 48_000]; 2], |s| {
        s.edit.delay_compensation = true;
        let t = s.tracks[0].id;
        maximizers(s, t, 1);
    });
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
    st.shared.heard.begin_record();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    let t0 = Instant::now();
    let at = |k: u32| t0 + Duration::from_micros(u64::from(k) * 16_000 / 3);
    for k in 0..5 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    // A second Maximizer goes in while the pass runs.
    let mut s = st.session.source().clone();
    let t = s.tracks[0].id;
    maximizers(&mut s, t, 2);
    st.session = soundcraft_mix::PreparedSendSession::owned(Arc::new(s));
    for k in 5..10 {
        st.callback_at = Some(at(k));
        st.fill(&mut [0.0; 512], 2);
    }
    let one = Duration::try_from_secs_f64(MAXIMIZER as f64 / 48_000.0).unwrap();
    let (heard, _) = st.shared.heard.take_start_heard(0.0, 48_000.0, None, None, None).unwrap();
    assert!(near(heard.at, t0 + Duration::from_micros(6_750) + one), "latched with one Maximizer: {heard:?}");
    let (now, _) = st.shared.heard.heard_at(2_304.0, 48_000.0).unwrap();
    assert!(near(now.at, at(9) + Duration::from_micros(6_750) + 2 * one), "the latest callback has two: {now:?}");
    assert_eq!(st.shared.heard.compensation(), 2 * MAXIMIZER);
}

/// With no output latency reported (WASAPI, whose report is not taken) the record stamp still
/// carries the main mix's delay compensation, so a take placed without the device timing is
/// moved by it: two Maximizers on the playing track give 142 samples with compensation on and
/// none with it off (the inserts then delay what is heard without the mix knowing).
#[test]
fn a_record_stamp_without_an_output_latency_keeps_the_delay_compensation() {
    use soundcraft_model::ChannelFormat;
    use std::time::{Duration, Instant};
    for (pdc, want) in [(true, 2 * MAXIMIZER), (false, 0)] {
        let (mut st, tx) = audio_output_state_with(ChannelFormat::Stereo, vec![vec![0.0; 48_000]; 2], |s| {
            s.edit.delay_compensation = pdc;
            let t = s.tracks[0].id;
            maximizers(s, t, 2);
        });
        st.shared.heard.begin_record();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        let t0 = Instant::now();
        for k in 0..4u64 {
            st.callback_at = Some(t0 + Duration::from_micros(k * 16_000 / 3));
            st.fill(&mut [0.0; 512], 2);
        }
        assert_eq!(st.shared.output_latency.get(), None, "no output latency reported");
        let (_, latency) = st.shared.heard.take_start_heard(0.0, 48_000.0, None, None, None).unwrap();
        assert_eq!(latency, None, "the stamp has no output latency: the take is placed without the device timing");
        assert_eq!(st.shared.heard.take_start_compensation(0.0, 48_000.0), want, "pdc {pdc}");
    }
}

/// A record start stamped on a frame left over from a block rendered before an insert was added
/// counts with that block's compensation, not with that of the block the same fill renders next.
/// Frames are left over when the device rate differs from the session's (44.1 kHz here).
#[test]
fn a_record_stamp_counts_with_the_compensation_of_the_block_that_rendered_its_frame() {
    use soundcraft_model::ChannelFormat;
    use std::time::{Duration, Instant};
    let (mut st, tx) = audio_output_state_with(ChannelFormat::Stereo, vec![vec![0.0; 48_000]; 2], |s| {
        s.edit.delay_compensation = true;
        let t = s.tracks[0].id;
        maximizers(s, t, 1);
    });
    st.device_rate = 44_100.0;
    st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
    let t0 = Instant::now();
    let mut k = 0u64;
    let mut fill = |st: &mut AudioState| {
        st.callback_at = Some(t0 + Duration::from_micros(k * 5_805));
        k += 1;
        st.fill(&mut [0.0; 512], 2);
    };
    // Play until a fill ends inside a block: its next frame comes from that block.
    for _ in 0..64 {
        fill(&mut st);
        if st.read < st.pending_len as f64 {
            break;
        }
    }
    assert!(st.read < st.pending_len as f64, "a frame is left over");
    // A second Maximizer goes in, and the record pass begins, before the next fill.
    let mut s = st.session.source().clone();
    let t = s.tracks[0].id;
    maximizers(&mut s, t, 2);
    st.session = soundcraft_mix::PreparedSendSession::owned(Arc::new(s));
    st.shared.heard.begin_record();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    fill(&mut st);
    assert!(st.shared.heard.record_start_heard(0.0, 48_000.0).is_some(), "the record start is stamped");
    assert_eq!(st.shared.heard.take_start_compensation(0.0, 48_000.0), MAXIMIZER, "the left-over frame's block had one Maximizer");
    fill(&mut st);
    assert_eq!(st.shared.heard.compensation(), 2 * MAXIMIZER, "later blocks have two");
}

#[test]
fn mono_device_averages_stereo_before_clipping() {
    use soundcraft_model::ChannelFormat;
    // Right only, left only, identical, opposite polarity, and levels that must be averaged
    // before clipping either side to the device's range.
    let left = [0.0, 0.8, 0.8, 0.8, 2.0, -2.0, 2.0];
    let right = [0.8, 0.0, 0.8, -0.8, -0.5, 0.5, 2.0];
    let expected = [0.4, 0.4, 0.8, 0.0, 0.75, -0.75, 1.0];
    for callback in [1, 37, 512] {
        let channels = [left, right].map(|pattern| (0..2048).map(|i| pattern[i % pattern.len()]).collect());
        let mut st = audio_output_state(ChannelFormat::Stereo, channels.into());
        let mut out = vec![0.0; callback];
        for block in 0..3 {
            st.fill(&mut out, 1);
            for (i, actual) in out.iter().enumerate() {
                let at = block * callback + i;
                assert!((actual - expected[at % expected.len()]).abs() < 1e-6, "callback {callback}, sample {at}: {actual}");
            }
        }
    }
}

#[test]
fn resampling_at_a_short_block_edge_does_not_mix_in_stale_frames() {
    use soundcraft_model::ChannelFormat;
    // DC for the first long block, then silence. The device runs slower than the session, so
    // reads land between frames; a short block leaves the long block's DC past `pending_len`.
    let mut st = audio_output_state(ChannelFormat::Stereo, vec![vec![0.8; BLOCK]; 2]);
    st.device_rate = 44_100.0;
    // What is to be heard: the clip and the silence after it, converted as a whole.
    let clip = [0.8; BLOCK].into_iter().chain([0.0; BLOCK]).collect();
    let converted = soundcraft_dsp::offline::resample(&[clip], 48_000, 44_100).remove(0);
    // With the frames the filter reads ahead, one whole block.
    let mut long = vec![0.0; 2 * 436];
    st.fill(&mut long, 2);
    assert_eq!(st.pending_len, BLOCK);
    let mut short = [0.0; 2 * 8];
    for call in 0..20 {
        st.fill(&mut short, 2);
        assert!(st.pending_len < BLOCK);
        for (frame, expected) in short.chunks(2).zip(&converted[436 + call * 8..]) {
            let tolerance = if *expected == 0.0 { 1e-6 } else { 1e-4 };
            assert!(frame.iter().all(|x| (x - expected).abs() < tolerance), "call {call}: {frame:?}, not {expected}");
        }
    }
}

/// How far `out` is from the steady tone of `hz` that fits it best, as a share of that tone, and the
/// amplitude of that tone.
fn off_a_pure_tone(out: &[f32], hz: f64, rate: f64) -> (f64, f64) {
    let wave = |n: usize| (std::f64::consts::TAU * hz / rate * n as f64).sin_cos();
    let (mut ss, mut cc, mut sc, mut ys, mut yc) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (n, y) in out.iter().enumerate() {
        let (y, (s, c)) = (f64::from(*y), wave(n));
        ss += s * s;
        cc += c * c;
        sc += s * c;
        ys += y * s;
        yc += y * c;
    }
    let det = ss * cc - sc * sc;
    let (a, b) = ((ys * cc - yc * sc) / det, (yc * ss - ys * sc) / det);
    let off: f64 = out.iter().enumerate().map(|(n, y)| (f64::from(*y) - a * wave(n).0 - b * wave(n).1).powi(2)).sum();
    ((off / (out.len() as f64 * (a * a + b * b) / 2.0)).sqrt(), (a * a + b * b).sqrt())
}

/// A session at one rate on a device at another, with `audio` at its start and a track that
/// monitors an input nothing comes in on.
fn clip_on_a_device(session_rate: u32, device_rate: u32, audio: Vec<f32>) -> (AudioState, Sender<Cmd>) {
    use soundcraft_model::{ChannelFormat, Clip, SourceAudio, SourceId, TrackKind};
    let (st, tx, _ring, mut s, monitored) = monitor_session(session_rate, device_rate);
    s.edit.click = false;
    s.track_mut(monitored).unwrap().mixer.input_monitor = true;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let frames = audio.len() as i64;
    let source = SourceAudio::new(craft_audio::AudioBuffer { sample_rate: session_rate, channels: vec![audio] });
    s.pool.insert(SourceId(5), Arc::new(source));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "clip", SourceId(5), 0, 0, frames));
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    (st, tx)
}

/// Half a second of a tone in a session at `rate`.
fn tone(hz: f64, rate: u32) -> Vec<f32> {
    (0..rate / 2).map(|n| 0.5 * (std::f64::consts::TAU * hz * f64::from(n) / f64::from(rate)).sin() as f32).collect()
}

/// A session that runs at another rate than the device is converted without adding to it (#1790).
#[test]
fn a_tone_stays_pure_on_a_device_at_another_rate() {
    for (session_rate, device_rate) in [(44_100, 48_000), (48_000, 44_100), (48_000, 96_000), (96_000, 48_000)] {
        for hz in [997.0, 5_000.0] {
            let (mut st, tx) = clip_on_a_device(session_rate, device_rate, tone(hz, session_rate));
            tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
            let mut out = vec![0.0; 30 * 512];
            for callback in out.chunks_mut(512) {
                st.fill(callback, 1);
            }
            let (off, amplitude) = off_a_pure_tone(&out[1024..], hz, f64::from(device_rate));
            assert!(off < 1e-4, "{hz} Hz from {session_rate} to {device_rate} Hz: {:.1} dB off", 20.0 * off.log10());
            // The level is that of the clip (0.5, centred under the -3 dB pan law), not what the output has.
            let expected = 0.5 * f64::from(soundcraft_dsp::db_to_gain(-3.0));
            assert!(
                (amplitude - expected).abs() < 1e-3 * expected,
                "{hz} Hz from {session_rate} to {device_rate} Hz: amplitude {amplitude}, not {expected}"
            );
        }
    }
}

#[test]
fn a_tone_too_high_for_the_device_is_not_heard_as_a_lower_one() {
    // A device at 32 kHz plays up to 16 kHz.
    let (mut st, tx) = clip_on_a_device(48_000, 32_000, tone(20_000.0, 48_000));
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0; 20 * 512];
    for callback in out.chunks_mut(512) {
        st.fill(callback, 1);
    }
    let loudest = out[1024..].iter().fold(0.0f32, |a, x| a.max(x.abs()));
    assert!(loudest < 1e-4, "{loudest}");
}

/// The filter reads past the frame that is played. The transport stops once the last frame before
/// the end is played, not once it is read.
#[test]
fn playback_on_a_device_at_another_rate_goes_on_to_its_last_frame() {
    let (mut st, tx) = clip_on_a_device(48_000, 44_100, vec![0.5; 9600]);
    tx.send(Cmd::Play { id: 0, from: 0, end: Some(4800), looped: None }).unwrap();
    let mut out = vec![0.0; 6000];
    for callback in out.chunks_mut(256) {
        st.fill(callback, 1);
    }
    // 4800 frames of the session last 4410 of the device. What comes after them is the end of the
    // filter, as when a whole file that ends there is converted, and then silence.
    // The clip of 0.5, centred under the -3 dB pan law.
    let level = 0.5 * soundcraft_dsp::db_to_gain(-3.0);
    let played = [level; 4800].into_iter().chain([0.0; BLOCK]).collect();
    let converted = soundcraft_dsp::offline::resample(&[played], 48_000, 44_100).remove(0);
    for (n, (x, expected)) in out.iter().zip(&converted).enumerate() {
        assert!((x - expected).abs() < 1e-4, "frame {n}: {x}, not {expected}");
    }
    assert!(out[converted.len()..].iter().all(|x| x.abs() < 1e-6), "the last frame heard is {:?}", out.iter().rposition(|x| x.abs() >= 1e-6));
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 4800);
}

/// With nothing monitored too: the end of the filter is heard, as in a converted file that goes on in silence,
/// and nothing after it.
#[test]
fn playback_on_a_device_at_another_rate_is_as_long_as_a_converted_file() {
    let (mut st, tx) = clip_on_a_device(48_000, 44_100, vec![0.5; 9600]);
    st.fill(&mut [0.0], 1);
    let mut s = Session::clone(&st.session);
    s.tracks.iter_mut().for_each(|t| t.mixer.input_monitor = false);
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: Some(4800), looped: None }).unwrap();
    let mut out = vec![0.0; 6000];
    for callback in out.chunks_mut(256) {
        st.fill(callback, 1);
    }
    // The clip of 0.5, centred under the -3 dB pan law.
    let level = 0.5 * soundcraft_dsp::db_to_gain(-3.0);
    let played = [level; 4800].into_iter().chain([0.0; BLOCK]).collect();
    let converted = soundcraft_dsp::offline::resample(&[played], 48_000, 44_100).remove(0);
    for (n, (x, expected)) in out.iter().zip(&converted).enumerate() {
        assert!((x - expected).abs() < 1e-4, "frame {n}: {x}, not {expected}");
    }
    assert!(out[converted.len()..].iter().all(|x| *x == 0.0), "the last frame heard is {:?}", out.iter().rposition(|x| *x != 0.0));
}

#[test]
fn what_was_rendered_ahead_of_the_playhead_is_not_heard_after_a_stop() {
    let (mut st, tx) = clip_on_a_device(48_000, 44_100, vec![0.5; 9600]);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0; 256];
    st.fill(&mut out, 1);
    assert!(out[200].abs() > 0.1, "the clip plays");
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 1);
    assert!(out.iter().all(|x| x.abs() < 1e-6), "{:?}", &out[..40]);

    // Nor when a track is recorded and no input is heard.
    let mut s = Session::clone(&st.session);
    s.tracks.iter_mut().for_each(|t| t.mixer.input_monitor = false);
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    st.fill(&mut out, 1);
    assert!(out[200].abs() > 0.1, "the clip plays");
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 1);
    assert!(out.iter().all(|x| x.abs() < 1e-6), "{:?}", &out[..40]);
}

#[test]
fn mono_device_preserves_centered_mono_level_and_includes_surround_right_channels() {
    use soundcraft_model::ChannelFormat;
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let mut mono = audio_output_state(ChannelFormat::Mono, vec![vec![0.8; 512]]);
    let mut out = [0.0; 128];
    mono.fill(&mut out, 1);
    let centered = 0.8 * soundcraft_dsp::db_to_gain(-3.0);
    assert!(out.iter().all(|x| (*x - centered).abs() < 1e-6), "a centered mono track keeps its rendered level under the -3 dB pan law");

    // Independently exercise each SMPTE 5.1 channel: L, R, C, LFE, Ls, Rs.
    let channels = (0..6).map(|c| (0..512).map(|i| if i % 6 == c { 0.8 } else { 0.0 }).collect()).collect();
    let mut surround = audio_output_state(ChannelFormat::Surround51, channels);
    surround.fill(&mut out, 1);
    let expected = [0.4, 0.4, 0.8 * h, 0.0, 0.4 * h, 0.4 * h];
    for (i, actual) in out.iter().enumerate() {
        assert!((actual - expected[i % expected.len()]).abs() < 1e-6, "surround sample {i}: {actual}");
    }
}

#[test]
fn mono_device_contains_overflow_from_opposite_surround_sides() {
    use soundcraft_model::ChannelFormat;
    let channels = [f32::MAX, -f32::MAX, 0.0, 0.0, f32::MAX, -f32::MAX].map(|v| vec![v; 128]);
    let mut st = audio_output_state(ChannelFormat::Surround51, channels.into());
    let mut out = [0.5; 128];
    st.fill(&mut out, 1);
    assert!(out.iter().all(|x| *x == 0.0), "overflow in the stereo fold-down must not send NaN to a mono device");
}

#[test]
fn interpolation_overflow_between_huge_samples_never_reaches_the_device() {
    use soundcraft_model::ChannelFormat;
    let alternating: Vec<f32> = (0..512).map(|i| if i % 2 == 0 { -3.4e38 } else { 3.4e38 }).collect();
    for (format, nch, device) in [(ChannelFormat::Stereo, 2, 2), (ChannelFormat::Stereo, 2, 8), (ChannelFormat::Mono, 1, 1)] {
        let mut st = audio_output_state(format, vec![alternating.clone(); nch]);
        let mut out = vec![0.5; 64 * device];
        st.fill(&mut out, device);
        assert!(out.iter().all(|x| x.is_finite() && (-1.0..=1.0).contains(x)), "{format:?} on {device} channels: {out:?}");
    }
}

#[test]
fn surround_main_maps_to_device_channels_or_folds_down() {
    use soundcraft_model::{ChannelFormat, Clip, SourceAudio, SourceId, TrackKind};
    let mut s = soundcraft_model::Session::default();
    s.outputs[0].format = ChannelFormat::Surround51;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Surround51, None);
    let chans: Vec<Vec<f32>> = (0..6).map(|c| vec![0.1 * (c + 1) as f32; 48_000]).collect();
    s.pool.insert(SourceId(5), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: chans })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "x", SourceId(5), 0, 0, 48_000));
    let s = Arc::new(s);
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::clone(&s), 48_000.0, channel().0);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    // An 8-channel device: channels in order, the rest silent.
    let mut out = vec![0.0f32; 8 * 256];
    st.fill(&mut out, 8);
    let f = &out[8 * 100..8 * 101];
    for c in 0..6 {
        assert!((f[c] - 0.1 * (c + 1) as f32).abs() < 1e-5, "{f:?}");
    }
    assert!(f[6] == 0.0 && f[7] == 0.0);
    // A stereo device: ITU fold-down.
    let mut out = vec![0.0f32; 2 * 256];
    st.fill(&mut out, 2);
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let l = (0.1 + h * 0.3 + h * 0.5f32).min(1.0);
    assert!((out[200] - l).abs() < 1e-4, "{} vs {l}", out[200]);
    assert_eq!(shared.meters.lock().unwrap().main.peaks.len(), 6);
}

#[test]
fn instances_arrive_with_the_session_and_leave_through_the_return_channel() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new("clap:test.fake"));
    let s = Arc::new(s);
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(soundcraft_model::Session::default()), 48_000.0, gtx);
    let plugin = soundcraft_dsp::create("gain").unwrap();
    tx.send(Cmd::Session(
        Arc::clone(&s),
        vec![PreparedInstance { track: t, slot: 1, id: "clap:test.fake".into(), ch: 2, plugin, values: None }],
        None,
    ))
    .unwrap();
    let mut out = vec![0.0f32; 256];
    st.fill(&mut out, 2);
    assert!(grx.try_recv().is_err(), "nothing retired yet");
    // A session without the insert retires the instance to the return channel.
    tx.send(Cmd::Session(Arc::new(soundcraft_model::Session::default()), Vec::new(), None)).unwrap();
    st.fill(&mut out, 2);
    assert_eq!(grx.try_recv().unwrap().len(), 1);
    // A sample-rate change rebuilds the engine without dropping plugins on this thread.
    tx.send(Cmd::Session(
        Arc::clone(&s),
        vec![PreparedInstance {
            track: t,
            slot: 1,
            id: "clap:test.fake".into(),
            ch: 2,
            plugin: soundcraft_dsp::create("gain").unwrap(),
            values: None,
        }],
        None,
    ))
    .unwrap();
    st.fill(&mut out, 2);
    let mut s44 = (*s).clone();
    s44.sample_rate = soundcraft_time::SampleRate::new(44_100).unwrap();
    tx.send(Cmd::Session(Arc::new(s44), Vec::new(), None)).unwrap();
    st.fill(&mut out, 2);
    assert_eq!(grx.try_recv().unwrap().len(), 1);
}

#[test]
fn plugin_states_are_read_without_the_audio_thread() {
    let mut side = Side::new(48_000.0, channel().1);
    let (a, b) = (TrackId(1), TrackId(2));
    side.states.insert((b, 0), Box::new(|| Some(b"b0".to_vec())));
    side.states.insert((a, soundcraft_mix::INSTRUMENT_SLOT), Box::new(|| Some(b"synth".to_vec())));
    side.states.insert((a, 3), Box::new(|| Some(b"a3".to_vec())));
    side.states.insert((a, 4), Box::new(|| None));
    let want = vec![(a, 3, b"a3".to_vec()), (a, soundcraft_mix::INSTRUMENT_SLOT, b"synth".to_vec()), (b, 0, b"b0".to_vec())];
    assert_eq!(side.capture_states(), want);
    side.forget((a, 3));
    assert_eq!(side.capture_states(), want[1..]);
}

/// Answers parameter text. `window` is false for a parameter-only handle.
struct Answer {
    window: bool,
    text: &'static str,
    from_text: Option<f32>,
    value: Option<f32>,
}

impl PluginEditor for Answer {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        false
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
    fn has_window(&self) -> bool {
        self.window
    }
    fn value_text(&mut self, _id: &str, _value: f32) -> Option<String> {
        Some(self.text.to_string())
    }
    fn value_from_text(&mut self, _id: &str, _text: &str) -> Option<f32> {
        self.from_text
    }
    fn param(&self, _id: &str) -> Option<f32> {
        self.value
    }
}

#[test]
fn live_plugins_follow_a_created_editor_and_a_window_is_optional() {
    let player = Player::new(Arc::new(Session::default()));
    let track = TrackId(7);
    {
        let mut side = player.side();
        side.shadow.insert((track, 0), ("clap:live".into(), 2, true));
        side.editors.insert((track, 0), Box::new(Answer { window: true, text: "LIVE", from_text: Some(0.5), value: Some(0.42) }));
        side.shadow.insert((track, 1), ("clap:does.not.exist".into(), 2, false));
        side.shadow.insert((track, 2), ("clap:no-editor".into(), 2, true));
        side.shadow.insert((track, 3), ("au:param-only".into(), 2, true));
        side.editors.insert((track, 3), Box::new(Answer { window: false, text: "AU", from_text: Some(1.0), value: Some(2.0) }));
    }
    assert!(player.has_editor(track, 0));
    assert!(!player.has_editor(track, 1));
    assert!(!player.has_editor(track, 2));
    assert!(!player.has_editor(track, 3), "a parameter-only handle is not an editor window");

    let mut live = player.live_plugins();
    let at = |slot, plugin| LiveSlot { track, slot, plugin };
    assert_eq!(live.plugin_id(track, 0).as_deref(), Some("clap:live"));
    assert_eq!(live.value(at(0, "clap:live"), "gain"), Some(0.42));
    assert_eq!(live.value_text(at(0, "clap:live"), "gain", 0.42).as_deref(), Some("LIVE"));
    assert_eq!(live.value_from_text(at(0, "clap:live"), "gain", "x"), Some(0.5));
    assert_eq!(live.plugin_id(track, 1), None, "a failed create is not a live source");
    assert_eq!(live.value(at(1, "clap:does.not.exist"), "gain"), None);
    assert_eq!(live.plugin_id(track, 2), None, "no editor handle, so text cannot be read");
    assert_eq!(live.plugin_id(track, 3).as_deref(), Some("au:param-only"));
    assert_eq!(live.value(at(3, "au:param-only"), "p"), Some(2.0));
    assert_eq!(live.value_from_text(at(3, "au:param-only"), "p", "1"), Some(1.0));
}

#[test]
fn a_live_answer_is_for_the_plugin_the_caller_expects_even_after_the_slot_changes() {
    let player = Player::new(Arc::new(Session::default()));
    let track = TrackId(7);
    let at = LiveSlot { track, slot: 0, plugin: "clap:before" };
    {
        let mut side = player.side();
        side.shadow.insert((track, 0), ("clap:before".into(), 2, true));
        side.editors.insert((track, 0), Box::new(Answer { window: false, text: "BEFORE", from_text: Some(0.5), value: Some(0.25) }));
    }
    let mut live = player.live_plugins();
    assert_eq!(live.plugin_id(track, 0).as_deref(), Some("clap:before"));
    assert_eq!(live.value_text(at, "gain", 0.5).as_deref(), Some("BEFORE"));

    // The slot is replaced between the caller's id check and its next call.
    {
        let mut side = player.side();
        side.shadow.insert((track, 0), ("clap:after".into(), 2, true));
        side.editors.insert((track, 0), Box::new(Answer { window: false, text: "AFTER", from_text: Some(0.9), value: Some(0.75) }));
    }
    assert_eq!(live.value_text(at, "gain", 0.5), None, "the new plugin does not answer for the old one");
    assert_eq!(live.value_from_text(at, "gain", "x"), None);
    assert_eq!(live.value(at, "gain"), None);
    let after = LiveSlot { plugin: "clap:after", ..at };
    assert_eq!(live.value_text(after, "gain", 0.5).as_deref(), Some("AFTER"));
}

struct Window(bool);

impl PluginEditor for Window {
    fn open(&mut self) -> Result<(), String> {
        self.0 = true;
        Ok(())
    }
    fn close(&mut self) {
        self.0 = false;
    }
    fn is_open(&self) -> bool {
        self.0
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
}

/// An open window whose plugin takes long to draw, and counts how often it could.
struct SlowWindow(Arc<AtomicU64>);

impl PluginEditor for SlowWindow {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        true
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        vec![("gain".into(), 1.0)]
    }
    fn service_window(&mut self) {
        std::thread::sleep(super::callback::WINDOWS_FOR);
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// One UI frame can't wait for every window of slow plugins, or nothing in SoundCraft answers.
#[test]
fn slow_plugin_windows_take_turns() {
    let mut side = Side::new(48_000.0, channel().1);
    let drawn: Vec<_> = (0..5).map(|_| Arc::new(AtomicU64::new(0))).collect();
    for (slot, n) in drawn.iter().enumerate() {
        side.editors.insert((TrackId(1), slot), Box::new(SlowWindow(n.clone())));
    }
    let counts = || drawn.iter().map(|n| n.load(Ordering::Relaxed)).collect::<Vec<_>>();
    side.service_windows();
    assert_eq!(counts().iter().sum::<u64>(), 1, "one slow window used up the time of this frame");
    for _ in 1..drawn.len() {
        side.service_windows();
    }
    assert!(counts().iter().all(|&n| n == 1), "each window had its turn: {:?}", counts());
    // The one served last goes away: the others still follow each other.
    side.editors.remove(&(TrackId(1), 4));
    for _ in 1..drawn.len() {
        side.service_windows();
    }
    assert_eq!(counts(), [2, 2, 2, 2, 1]);
}

/// A window whose plugin sets a value and writes the window's size into its state once it gets its first turn.
struct SetsUpAtItsTurn {
    open: bool,
    size: Arc<AtomicU64>,
    report: Vec<(String, f32)>,
}

impl PluginEditor for SetsUpAtItsTurn {
    fn open(&mut self) -> Result<(), String> {
        self.open = true;
        Ok(())
    }
    fn close(&mut self) {
        self.open = false;
    }
    fn is_open(&self) -> bool {
        self.open
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        std::mem::take(&mut self.report)
    }
    fn service_window(&mut self) {
        if self.size.swap(1, Ordering::Relaxed) == 0 {
            self.report.push(("gain".into(), 1.0));
        }
    }
}

/// Behind many slow windows a new one can still wait for its first turn when it has been open for a moment. What its
/// plugin does then is no edit of the user's, and no reason to save its defaults over settings it refused.
#[test]
fn a_window_that_waited_for_its_first_turn_brings_no_edit() {
    let mut side = Side::new(48_000.0, channel().1);
    for slot in 0..3 {
        side.editors.insert((TrackId(1), slot), Box::new(SlowWindow(Arc::default())));
    }
    let k = (TrackId(2), 0);
    let size = Arc::new(AtomicU64::new(0));
    let live = Arc::clone(&size);
    side.states.insert(k, Box::new(move || Some(live.load(Ordering::Relaxed).to_le_bytes().to_vec())));
    side.editors.insert(k, Box::new(SetsUpAtItsTurn { open: false, size: Arc::clone(&size), report: Vec::new() }));
    side.refused.insert(k, callback::Refused::Unopened(Vec::new()));
    side.open_editor(k).unwrap();
    side.service_windows();
    assert_eq!(size.load(Ordering::Relaxed), 0, "still waiting");
    side.heard.get_mut(&k).unwrap().opened = std::time::Instant::now().checked_sub(OPENING * 2);
    let mut edits = side.editor_edits();
    for _ in 0..side.editors.len() {
        side.service_windows();
        edits.extend(side.editor_edits());
    }
    assert_ne!(size.load(Ordering::Relaxed), 0, "it had its turn");
    assert!(edits.iter().all(|(track, ..)| *track != k.0), "{edits:?}");
    assert!(side.capture_states().is_empty(), "the refused settings stay");
}

/// An editor that records the values it is shown, and says whether it can show them.
struct Shown(Arc<Mutex<Vec<(String, f32)>>>, bool);

impl PluginEditor for Shown {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        true
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
    fn set_param(&mut self, id: &str, value: f32) {
        self.0.lock().unwrap().push((id.to_string(), value));
    }
    fn shows_host_values(&self) -> bool {
        self.1
    }
}

/// #2230: a linked value the UI sends back reaches the editor, and the reply says whether that
/// editor can show it, so the UI knows to take an uncorrectable report as an edit instead.
#[test]
fn a_value_set_in_an_editor_reaches_it_and_says_whether_it_shows() {
    let mut side = Side::new(48_000.0, channel().1);
    let (vst, clap) = ((TrackId(1), 0), (TrackId(2), 0));
    let (got_vst, got_clap) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    side.editors.insert(vst, Box::new(Shown(got_vst.clone(), true)));
    side.editors.insert(clap, Box::new(Shown(got_clap.clone(), false)));
    assert!(side.editor_set_param(vst, "gain", -6.0), "an editor that shows host values took it");
    assert!(!side.editor_set_param(clap, "gain", -6.0), "one that can't is reported");
    assert!(!side.editor_set_param((TrackId(3), 0), "gain", -6.0), "no editor, nothing taken");
    assert_eq!(*got_vst.lock().unwrap(), [("gain".to_string(), -6.0)]);
    assert_eq!(*got_clap.lock().unwrap(), [("gain".to_string(), -6.0)]);
}

#[test]
fn an_instance_is_held_only_for_the_plugin_channels_and_generation_it_was_made_for() {
    let mut side = Side::new(48_000.0, channel().1);
    let k = (TrackId(1), 0);
    assert!(side.holds(k, None), "nothing made, nothing needed");
    assert!(!side.holds(k, Some(("clap:a", 2, 0))), "an instance not made yet isn't held");
    side.shadow.insert(k, ("clap:a".to_string(), 2, true));
    // Made for generation 0 (a slot never given a state on purpose).
    assert!(side.holds(k, Some(("clap:a", 2, 0))));
    assert!(!side.holds(k, Some(("clap:b", 2, 0))), "another plugin replaces it");
    assert!(!side.holds(k, Some(("clap:a", 1, 0))), "another channel count replaces it");
    assert!(!side.holds(k, Some(("clap:a", 2, 4))), "another state generation replaces it");
    assert!(!side.holds(k, None), "a slot that needs none drops it");
}

#[test]
fn the_audio_state_comes_back_even_when_the_callback_is_released_late_on_another_thread() {
    // What cpal does with the callback when the stream goes, or (ALSA) when the device does.
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let session = Arc::new(Session::new("t", soundcraft_time::SampleRate::new(48_000).unwrap()));
    let st = AudioState::new(channel().1, shared, session, 48_000.0, channel().0);
    let (back, returned) = mpsc::channel();
    let callback = ReturnedOnDrop::new(st, back);
    // Released a moment after the stream is dropped, like CoreAudio's device monitors can.
    let late = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        drop(callback);
    });
    assert!(drop_returned(&returned, std::time::Duration::from_secs(5)), "waited for and dropped here");
    late.join().unwrap();
    // Nothing more to wait for once the stream (the only sender) is gone.
    assert!(drop_returned(&returned, std::time::Duration::from_secs(5)));
}

#[test]
fn sessions_stop_going_out_once_the_audio_state_has_come_back_but_removed_editors_still_go() {
    let shared = || {
        Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            ringing: AtomicBool::new(false),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            event_start: AtomicI64::new(i64::MIN),
            output_latency: Default::default(),
            probe: Default::default(),
            one_device: AtomicBool::new(true),
            moved: Default::default(),
            heard: Default::default(),
            audition: Default::default(),
            preview: Default::default(),
            unplayable: Default::default(),
            held: Default::default(),
        })
    };
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut p = Player::silent_clock(shared(), tx, rx, 48_000, Arc::new(Mutex::new(Side::new(48_000.0, grx))), gtx);
    let session = Arc::new(Session::new("t", soundcraft_time::SampleRate::new(48_000).unwrap()));
    let (sent, out) = channel();
    p.tx = sent;
    let (back, returned) = mpsc::channel();
    p.returned = returned;
    p.update_session(Arc::clone(&session), &StateGenerations::new());
    assert!(out.try_iter().any(|c| matches!(c, Cmd::Publish(..))), "sent while the output lives");
    // The device went away: cpal released the callback, which handed its state back.
    drop(ReturnedOnDrop::new(AudioState::new(channel().1, shared(), Arc::clone(&session), 48_000.0, channel().0), back));
    // A plugin the session no longer has, with its editor: removed while the output was gone.
    let removed = (TrackId(9), 0);
    let closed = Arc::new(Mutex::new(None));
    p.side().shadow.insert(removed, ("clap:gone".into(), 2, true));
    p.side().editors.insert(removed, Box::new(Watched(Arc::clone(&closed))));
    assert!(p.has_editor(removed.0, removed.1));
    p.update_session(Arc::clone(&session), &StateGenerations::new());
    assert!(out.try_recv().is_err(), "nothing renders it any more");
    assert!(!p.has_editor(removed.0, removed.1), "the removed plugin's editor handle goes");
    assert!(closed.lock().unwrap().is_some(), "and its window is closed");
    drop(p);
}

/// The editors stay until a reconnect makes a new player, so a rename still has to reach them.
#[test]
fn a_rename_reaches_the_editors_while_the_output_is_gone() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let p = silent_player();
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:kept"));
    s.track_mut(t).unwrap().name = "Kick".into();
    let got = Arc::new(Mutex::new(Vec::new()));
    p.side().shadow.insert((t, 0), ("clap:kept".into(), 1, true));
    p.side().add_editor((t, 0), Box::new(Named(got.clone())));
    p.side().name_tracks(&s);
    p.fault.gone.store(true, Ordering::Relaxed);
    s.track_mut(t).unwrap().name = "Kick In".into();
    for _ in 0..2 {
        assert!(!p.update_session_with(Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()), "the output is gone");
    }
    assert_eq!(*got.lock().unwrap(), ["Kick", "Kick In"]);
}

/// An open editor that records the thread that closed it.
struct Watched(Arc<Mutex<Option<std::thread::ThreadId>>>);

impl PluginEditor for Watched {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {
        *self.0.lock().unwrap() = Some(std::thread::current().id());
    }
    fn is_open(&self) -> bool {
        self.0.lock().unwrap().is_none()
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
}

#[test]
fn dropping_the_player_closes_its_editors_on_the_dropping_thread() {
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let p = Player::silent_clock(shared, tx, rx, 48_000, Arc::new(Mutex::new(Side::new(48_000.0, grx))), gtx);
    let closed = Arc::new(Mutex::new(None));
    p.side().editors.insert((TrackId(1), 0), Box::new(Watched(Arc::clone(&closed))));
    assert!(p.editor_open(TrackId(1), 0));
    drop(p);
    assert_eq!(*closed.lock().unwrap(), Some(std::thread::current().id()), "closed on the dropping thread, before the audio side goes");
}

/// An editor that can't open or come forward, and whether it is open.
struct Unraisable(Arc<AtomicBool>);

impl PluginEditor for Unraisable {
    fn open(&mut self) -> Result<(), String> {
        Err("no view".into())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
}

#[test]
fn an_open_editor_that_cant_come_forward_leaves_no_reason_for_later() {
    let mut side = Side::new(48_000.0, channel().1);
    let k = (TrackId(1), 0);
    let open = Arc::new(AtomicBool::new(true));
    side.editors.insert(k, Box::new(Unraisable(open.clone())));
    assert!(side.open_editor(k).is_err());
    assert!(side.editor_errors.is_empty(), "the editor had opened");
    open.store(false, Ordering::Relaxed);
    assert!(side.open_editor(k).is_err());
    assert_eq!(side.editor_errors.get(&k).map(String::as_str), Some("no view"), "a closed one that can't open says why");
}

/// An editor that reports an edit at every poll.
struct Reports(bool);

impl PluginEditor for Reports {
    fn open(&mut self) -> Result<(), String> {
        self.0 = true;
        Ok(())
    }
    fn close(&mut self) {
        self.0 = false;
    }
    fn is_open(&self) -> bool {
        self.0
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        vec![("7".into(), 0.5)]
    }
}

#[test]
fn only_an_open_editor_makes_edits() {
    let mut side = Side::new(48_000.0, channel().1);
    let k = (TrackId(1), 0);
    side.add_editor(k, Box::new(Reports(false)));
    assert!(side.editor_edits().is_empty(), "values the plugin was given");
    side.open_editor(k).unwrap();
    assert!(side.editor_edits().is_empty(), "reported while its window opens");
    opened_a_while_ago(&mut side, k);
    assert_eq!(side.editor_edits(), vec![(k.0, k.1, "7".to_string(), 0.5)]);
    side.open_editor(k).unwrap();
    assert_eq!(side.editor_edits().len(), 1, "raising the open window doesn't start over");
    side.editors.get_mut(&k).unwrap().close();
    assert_eq!(side.editor_edits().len(), 1, "the last ones, made before it closed");
    assert!(side.editor_edits().is_empty());

    side.open_editor(k).unwrap();
    opened_a_while_ago(&mut side, k);
    assert_eq!(side.editor_edits().len(), 1);
    side.add_editor(k, Box::new(Reports(false)));
    assert!(side.editor_edits().is_empty(), "a new instance in the slot: the open window was another's");
}

#[test]
fn a_value_set_from_here_can_move_others_of_a_closed_editor() {
    let mut side = Side::new(48_000.0, channel().1);
    let k = (TrackId(1), 0);
    side.add_editor(k, Box::new(Reports(false)));
    side.editor_show_param(k, "3", 1.0);
    assert!(side.editor_edits().is_empty(), "not what moves with a value Undo brought back");
    side.editor_set_param(k, "3", 1.0);
    assert_eq!(side.editor_edits(), vec![(k.0, k.1, "7".to_string(), 0.5)]);
    side.editor_set_param(k, "3", 1.0);
    side.heard.get_mut(&k).unwrap().set = std::time::Instant::now().checked_sub(OPENING * 2);
    assert_eq!(side.editor_edits().len(), 1, "also when the next frame is a long time off");
    assert!(side.editor_edits().is_empty(), "a while later it speaks for itself again");
    side.value_set(k);
    assert_eq!(side.editor_edits().len(), 1, "also when the value goes another way, as an instrument's does");
    side.value_set((TrackId(2), 0));
    assert_eq!(side.heard.len(), 1, "a slot without an editor has nothing to report");
}

fn opened_a_while_ago(side: &mut Side, k: (TrackId, usize)) {
    side.heard.get_mut(&k).unwrap().opened = std::time::Instant::now().checked_sub(OPENING * 2);
    side.editor_edits();
}

/// Its editor opens by itself with the plugin's window, so having been open says nothing (#3034).
#[test]
fn a_refused_state_is_kept_until_the_plugin_changes_after_its_editor_opened() {
    let mut side = Side::new(48_000.0, channel().1);
    let k = (TrackId(1), 0);
    let state = Arc::new(Mutex::new(b"defaults".to_vec()));
    let live = Arc::clone(&state);
    side.states.insert(k, Box::new(move || Some(live.lock().unwrap().clone())));
    side.editors.insert(k, Box::new(Window(false)));
    side.refused.insert(k, callback::Refused::Unopened(Vec::new()));
    assert!(side.capture_states().is_empty());
    for _ in 0..2 {
        side.open_editor(k).unwrap();
        assert!(side.capture_states().is_empty() && side.capture_states_of(&[k]).is_empty(), "only opened");
    }
    for made in ["the user's", "defaults"] {
        *state.lock().unwrap() = made.as_bytes().to_vec();
        side.open_editor(k).unwrap();
        assert_eq!(side.capture_states(), vec![(TrackId(1), 0, made.as_bytes().to_vec())]);
    }
}

/// The plugin saves the window size with a setting it can change without reporting a parameter.
#[derive(Default)]
struct WindowState {
    visible: bool,
    size: u8,
    tone: u8,
    reports: Vec<(String, f32)>,
}

struct SavesWindowSize {
    state: Arc<Mutex<WindowState>>,
    attached: bool,
}

impl PluginEditor for SavesWindowSize {
    fn open(&mut self) -> Result<(), String> {
        self.state.lock().unwrap().visible = true;
        self.attached = true;
        Ok(())
    }
    fn close(&mut self) {
        if self.attached {
            let mut state = self.state.lock().unwrap();
            state.visible = false;
            state.size = 1;
            self.attached = false;
        }
    }
    fn is_open(&self) -> bool {
        self.state.lock().unwrap().visible
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        if !self.is_open() {
            self.close();
        }
        std::mem::take(&mut self.state.lock().unwrap().reports)
    }
}

fn refused_window(size: u8) -> (Player, Arc<Mutex<WindowState>>) {
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let p = Player::silent_clock(Shared::new(), tx, rx, 48_000, Arc::new(Mutex::new(Side::new(48_000.0, grx))), gtx);
    let state = Arc::new(Mutex::new(WindowState { size, ..Default::default() }));
    let live = Arc::clone(&state);
    p.set_state_reader(
        TrackId(1),
        0,
        Box::new(move || {
            let s = live.lock().unwrap();
            Some(vec![s.size, s.tone])
        }),
    );
    p.set_editor(TrackId(1), 0, Box::new(SavesWindowSize { state: Arc::clone(&state), attached: false }));
    p.set_state_refused(TrackId(1), 0);
    p.open_editor(TrackId(1), 0).unwrap();
    (p, state)
}

#[test]
fn a_refused_state_survives_the_host_closing_the_editor() {
    for all in [false, true] {
        let (p, state) = refused_window(0);
        opened_a_while_ago(&mut p.side(), (TrackId(1), 0));
        if all {
            p.close_editors();
        } else {
            p.close_editor(TrackId(1), 0);
        }
        assert_ne!(state.lock().unwrap().size, 0);
        assert!(p.capture_states().is_empty(), "only the window size changed, all {all}");
    }
}

#[test]
fn a_refused_state_survives_the_user_closing_the_window() {
    let (p, state) = refused_window(0);
    opened_a_while_ago(&mut p.side(), (TrackId(1), 0));
    state.lock().unwrap().visible = false;
    p.idle();
    assert_ne!(state.lock().unwrap().size, 0);
    assert!(p.capture_states().is_empty(), "idle removed the view");
}

#[test]
fn a_refused_state_survives_turning_a_knob_back_after_reopening() {
    for own_button in [false, true] {
        for (poll_first, set_here) in [(true, false), (false, false), (false, true)] {
            let (p, state) = refused_window(0);
            let mut side = p.side();
            let k = (TrackId(1), 0);
            opened_a_while_ago(&mut side, k);
            if own_button {
                state.lock().unwrap().visible = false;
            } else {
                side.close_editor(k);
            }
            assert!(side.editor_edits().is_empty());
            assert_eq!(state.lock().unwrap().size, 1);
            side.open_editor(k).unwrap();
            side.heard.get_mut(&k).unwrap().opened = std::time::Instant::now().checked_sub(OPENING * 2);
            if poll_first {
                assert!(side.editor_edits().is_empty());
            }
            if set_here {
                // On the first poll, only a value set from here can count as an edit.
                side.value_set(k);
            }
            let turn = |side: &mut Side, tone| {
                state.lock().unwrap().tone = tone;
                state.lock().unwrap().reports.push(("tone".into(), f32::from(tone)));
                side.editor_edits().len()
            };
            assert_eq!(turn(&mut side, 1), usize::from(poll_first || set_here));
            assert_eq!(turn(&mut side, 0), 1);
            assert!(
                side.capture_states().is_empty(),
                "only the window size changed, own button: {own_button}, poll first: {poll_first}, set here: {set_here}"
            );
            assert_eq!(turn(&mut side, 1), 1);
            assert_eq!(side.capture_states(), vec![(k.0, k.1, vec![1, 1])]);
        }
    }
}

#[test]
fn a_refused_state_survives_a_change_that_lasts_only_while_open() {
    let (p, state) = refused_window(1);
    state.lock().unwrap().size = 2;
    opened_a_while_ago(&mut p.side(), (TrackId(1), 0));
    assert!(p.capture_states().is_empty(), "the window finished opening");
    p.close_editor(TrackId(1), 0);
    assert!(p.capture_states().is_empty(), "the change went away");
}

fn edit_after_opening() -> Player {
    let (p, state) = refused_window(0);
    state.lock().unwrap().size = 2;
    opened_a_while_ago(&mut p.side(), (TrackId(1), 0));
    assert!(p.capture_states().is_empty(), "no edit yet");
    state.lock().unwrap().tone = 7;
    p.idle();
    p
}

#[test]
fn a_state_only_edit_after_a_refused_state_survives_closing() {
    let p = edit_after_opening();
    p.close_editor(TrackId(1), 0);
    assert_eq!(p.capture_states(), vec![(TrackId(1), 0, vec![1, 7])]);
}

#[test]
fn a_state_only_edit_after_a_refused_state_survives_reopening() {
    let p = edit_after_opening();
    p.close_editor(TrackId(1), 0);
    p.open_editor(TrackId(1), 0).unwrap();
    opened_a_while_ago(&mut p.side(), (TrackId(1), 0));
    assert_eq!(p.capture_states(), vec![(TrackId(1), 0, vec![1, 7])]);
}

/// An editor that reports these parameter edits, once.
struct ReportsOnce(bool, Arc<Mutex<Vec<(String, f32)>>>);

impl PluginEditor for ReportsOnce {
    fn open(&mut self) -> Result<(), String> {
        self.0 = true;
        Ok(())
    }
    fn close(&mut self) {
        self.0 = false;
    }
    fn is_open(&self) -> bool {
        self.0
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "tone").then_some(0.25)
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        std::mem::take(&mut self.1.lock().unwrap())
    }
}

/// A VST3 state has two parts: the settings, and what the editor shows.
fn vst3_state(settings: &[u8], view: &[u8]) -> Vec<u8> {
    let part = |bytes: &[u8]| [&u32::try_from(bytes.len()).unwrap().to_le_bytes(), bytes].concat();
    [b"SCV3".to_vec(), part(settings), part(view)].concat()
}

/// A VST3 plugin that refused its stored state, with its editor open.
struct RefusedVst3 {
    side: Side,
    state: Arc<Mutex<Vec<u8>>>,
    reports: Arc<Mutex<Vec<(String, f32)>>>,
}

impl RefusedVst3 {
    const SLOT: (TrackId, usize) = (TrackId(1), 0);

    fn new() -> RefusedVst3 {
        let mut side = Side::new(48_000.0, channel().1);
        let state = Arc::new(Mutex::new(vst3_state(b"defaults", b"page 1")));
        let (live, reports) = (Arc::clone(&state), Arc::default());
        side.shadow.insert(Self::SLOT, ("vst3:00000000000000000000000000000001".into(), 2, true));
        side.states.insert(Self::SLOT, Box::new(move || Some(live.lock().unwrap().clone())));
        side.editors.insert(Self::SLOT, Box::new(ReportsOnce(false, Arc::clone(&reports))));
        side.refused.insert(Self::SLOT, callback::Refused::Unopened(vec!["tone"]));
        side.open_editor(Self::SLOT).unwrap();
        opened_a_while_ago(&mut side, Self::SLOT);
        RefusedVst3 { side, state, reports }
    }

    /// What a save takes from the plugin once it holds `state`, and its editor has reported a parameter if it `reports`.
    fn saved(&mut self, state: Vec<u8>, reports: bool) -> Option<Vec<u8>> {
        *self.state.lock().unwrap() = state;
        if reports {
            self.reports.lock().unwrap().push(("tone".into(), 0.5));
            assert_eq!(self.side.editor_edits(), vec![(TrackId(1), 0, "tone".into(), 0.5)]);
        }
        self.side.capture_states().pop().map(|(_, _, state)| state)
    }
}

#[test]
fn a_refused_state_is_kept_while_only_the_view_of_the_editor_changes() {
    let mut plugin = RefusedVst3::new();
    assert_eq!(plugin.saved(vst3_state(b"defaults", b"page 2"), false), None, "only looked at");
    let made = vst3_state(b"the user's", b"page 2");
    assert_eq!(plugin.saved(made.clone(), false), Some(made));
}

/// Some plugins keep a parameter only in the part for what the editor shows.
#[test]
fn a_parameter_that_a_plugin_keeps_with_the_view_ends_a_refused_state() {
    let mut plugin = RefusedVst3::new();
    let made = vst3_state(b"defaults", b"page 1, tone 0.5");
    assert_eq!(plugin.saved(made.clone(), true), Some(made));
}

#[test]
fn a_refused_state_is_kept_when_the_editor_reports_a_parameter_that_has_not_changed() {
    let mut plugin = RefusedVst3::new();
    assert_eq!(plugin.saved(vst3_state(b"defaults", b"page 1"), true), None);
}

/// The editor reports the value a parameter has already, and then the user only turns its page.
#[test]
fn a_refused_state_is_kept_when_another_page_follows_a_report_of_the_same_value() {
    let mut plugin = RefusedVst3::new();
    plugin.reports.lock().unwrap().push(("tone".into(), 0.25));
    assert_eq!(plugin.side.editor_edits(), vec![(TrackId(1), 0, "tone".into(), 0.25)]);
    assert_eq!(plugin.saved(vst3_state(b"defaults", b"page 2"), false), None);
}

/// An editor whose plugin writes the size of its window into its settings as the window goes. `edit` is a change the user
/// made that reaches the plugin only then, and is reported at the next poll.
struct SizeAtClose {
    shown: Arc<AtomicBool>,
    first_block: Option<Arc<AtomicBool>>,
    there: bool,
    state: Arc<Mutex<Vec<u8>>>,
    edit: Arc<Mutex<Option<f32>>>,
    reports: Vec<(String, f32)>,
}

impl PluginEditor for SizeAtClose {
    fn open(&mut self) -> Result<(), String> {
        self.shown.store(true, Ordering::Relaxed);
        self.there = true;
        Ok(())
    }
    fn close(&mut self) {
        self.shown.store(false, Ordering::Relaxed);
        if std::mem::take(&mut self.there) {
            let mut state = self.state.lock().unwrap();
            state.extend(b", 640 x 480");
            if let Some(tone) = self.edit.lock().unwrap().take() {
                state.extend(b", tone");
                self.reports.push(("tone".into(), tone));
            }
        }
    }
    fn is_open(&self) -> bool {
        self.shown.load(Ordering::Relaxed)
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "tone").then_some(0.25)
    }
    fn edits_come_with_a_block(&self) -> bool {
        self.first_block.is_some()
    }
    fn blocks_run(&self) -> u64 {
        self.first_block.as_ref().is_some_and(|ran| ran.load(Ordering::Relaxed)).into()
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        if !self.is_open() {
            self.close(); // The user closed its window.
        }
        if self.edits_come_with_a_block() && self.blocks_run() == 0 {
            return Vec::new();
        }
        std::mem::take(&mut self.reports)
    }
}

#[test]
fn an_edit_that_arrives_as_the_editor_closes_ends_a_refused_state() {
    for (own_button, delayed) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut side = Side::new(48_000.0, channel().1);
        let k = (TrackId(1), 0);
        let (state, shown, edit) = (Arc::new(Mutex::new(b"defaults".to_vec())), Arc::new(AtomicBool::new(false)), Arc::default());
        let live = Arc::clone(&state);
        side.states.insert(k, Box::new(move || Some(live.lock().unwrap().clone())));
        let ran = Arc::new(AtomicBool::new(false));
        let editor = SizeAtClose {
            first_block: delayed.then(|| Arc::clone(&ran)),
            shown: Arc::clone(&shown),
            there: false,
            state,
            edit: Arc::clone(&edit),
            reports: Vec::new(),
        };
        side.editors.insert(k, Box::new(editor));
        side.refused.insert(k, callback::Refused::Unopened(vec!["tone"]));
        side.open_editor(k).unwrap();
        opened_a_while_ago(&mut side, k);
        side.editor_edits();
        side.editor_edits();
        *edit.lock().unwrap() = Some(0.5);
        if own_button {
            shown.store(false, Ordering::Relaxed);
        } else {
            side.close_editor(k);
        }
        if delayed {
            assert!(side.editor_edits().is_empty(), "the editor closed before the next audio block");
            ran.store(true, Ordering::Relaxed);
        }
        assert_eq!(side.editor_edits().len(), 1);
        assert!(!side.capture_states().is_empty(), "own button: {own_button}, delayed: {delayed}");
    }
}

/// Nothing is there to compare later states with, so the user's work must not be left out of saves as unchanged.
#[test]
fn a_plugin_that_gives_no_state_as_its_editor_opens_is_read_again_by_saves() {
    let mut side = Side::new(48_000.0, channel().1);
    let k = (TrackId(1), 0);
    let state = Arc::new(Mutex::new(None));
    let live = Arc::clone(&state);
    side.states.insert(k, Box::new(move || live.lock().unwrap().clone()));
    side.editors.insert(k, Box::new(Window(false)));
    side.refused.insert(k, callback::Refused::Unopened(Vec::new()));
    side.open_editor(k).unwrap();
    assert_eq!(side.capture_states_checked(), (Vec::new(), vec![k]), "a save says that it could not be read");
    *state.lock().unwrap() = Some(b"the user's".to_vec());
    assert_eq!(side.capture_states(), vec![(TrackId(1), 0, b"the user's".to_vec())]);
}

#[test]
fn preparing_an_inactive_track_closes_only_its_hosted_editors() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let mut session = Session::default();
    let target = session.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let neighbor = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let keys = [(target, 0), (target, soundcraft_mix::INSTRUMENT_SLOT), (neighbor, 0)];
    let mut side = Side::new(session.sample_rate.as_f64() as f32, channel().1);
    for key in keys {
        side.add_editor(key, Box::new(Window(false)));
        side.open_editor(key).unwrap();
    }
    session.track_mut(target).unwrap().inactive = true;
    side.prepare(&session, &StateGenerations::new());
    assert!(!side.editors[&keys[0]].is_open());
    assert!(!side.editors[&keys[1]].is_open());
    assert!(side.editors[&keys[2]].is_open());

    session.track_mut(target).unwrap().inactive = false;
    side.prepare(&session, &StateGenerations::new());
    side.open_editor(keys[0]).unwrap();
    assert!(side.editors[&keys[0]].is_open());
}

/// An editor whose plugin said its state changed (CLAP `state.mark_dirty`).
struct Dirty(bool);

impl PluginEditor for Dirty {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        true
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
    fn state_changed(&mut self) -> bool {
        std::mem::take(&mut self.0)
    }
}

/// A slot replaced since its instance was made still holds the old plugin's editor: its picture isn't taken for the
/// new plugin.
#[test]
fn an_editor_picture_comes_only_from_the_plugin_asked_for() {
    let mut side = Side::new(48_000.0, channel().1);
    let k = (TrackId(1), 0);
    side.shadow.insert(k, ("clap:old".to_string(), 2, true));
    side.editors.insert(k, Box::new(Dirty(false)));
    let replaced = side.capture(k, "clap:new").unwrap_err();
    assert!(replaced.contains("still loading"), "{replaced}");
    let same = side.capture(k, "clap:old").unwrap_err();
    assert!(!same.contains("still loading"), "the right plugin reaches its editor: {same}");
    let built_in = side.capture((TrackId(2), 0), "gain").unwrap_err();
    assert!(built_in.contains("no window"), "a built-in plugin never loads here: {built_in}");
    // A hosted plugin replaced by a built-in one whose update hasn't reached playback: its open editor still sits in
    // the slot, and its picture isn't the built-in's.
    let k2 = (TrackId(3), 0);
    side.shadow.insert(k2, ("clap:old".to_string(), 2, true));
    side.editors.insert(k2, Box::new(Dirty(false)));
    let replaced_by_built_in = side.capture(k2, "gain").unwrap_err();
    assert_eq!(replaced_by_built_in, built_in, "refused before the old editor is reached");
}

#[test]
fn changed_states_are_reported_once_and_read_for_the_session() {
    let mut side = Side::new(48_000.0, channel().1);
    let (a, b) = (TrackId(1), TrackId(2));
    let synth = (a, soundcraft_mix::INSTRUMENT_SLOT);
    side.states.insert((a, 0), Box::new(|| Some(b"a0".to_vec())));
    side.states.insert((a, 1), Box::new(|| Some(b"a1".to_vec())));
    side.states.insert(synth, Box::new(|| Some(b"synth".to_vec())));
    side.states.insert((b, 0), Box::new(|| Some(b"b0".to_vec())));
    side.editors.insert((a, 0), Box::new(Dirty(true)));
    side.editors.insert((a, 1), Box::new(Dirty(false)));
    side.editors.insert((b, 0), Box::new(Dirty(true)));
    side.refused.insert((b, 0), callback::Refused::Unopened(Vec::new()));
    let mut changed = side.changed_states();
    changed.sort();
    assert_eq!(changed, vec![(a, 0), (b, 0)]);
    assert!(side.changed_states().is_empty(), "each change is reported once");
    let want = vec![(a, 0, b"a0".to_vec()), (a, soundcraft_mix::INSTRUMENT_SLOT, b"synth".to_vec())];
    assert_eq!(side.capture_states_of(&[(a, 0), synth, (b, 0)]), want);
}

#[test]
fn a_state_marked_changed_while_loading_is_not_a_change() {
    let mut side = Side::new(48_000.0, channel().1);
    let k = (TrackId(1), 0);
    side.states.insert(k, Box::new(|| Some(b"loaded".to_vec())));
    side.add_editor(k, Box::new(Dirty(true)));
    assert!(side.changed_states().is_empty());
}

/// An editor that records the track names it is given.
struct Named(Arc<Mutex<Vec<String>>>);

impl PluginEditor for Named {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        false
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
    fn set_track_name(&mut self, name: &str) {
        self.0.lock().unwrap().push(name.to_string());
    }
}

/// A plugin learns the name of its track when its editor arrives and again when the track is
/// renamed, not on every session update; a new editor in the slot learns it too. Also when the
/// update goes out inside an earlier one that no callback has taken yet.
#[test]
fn editors_learn_their_track_name_once_and_again_on_rename() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let (tx, _rx) = channel();
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().name = "Kick".into();
    let got = Arc::new(Mutex::new(Vec::new()));
    side.add_editor((t, 0), Box::new(Named(got.clone())));
    publish(&mut side, &tx, s.clone());
    publish(&mut side, &tx, s.clone());
    assert_eq!(*got.lock().unwrap(), ["Kick"], "told once");
    s.track_mut(t).unwrap().name = "Kick In".into();
    publish(&mut side, &tx, s.clone());
    assert_eq!(side.publications.len(), 1, "the later updates went out inside the first");
    assert_eq!(*got.lock().unwrap(), ["Kick", "Kick In"], "told again on rename");
    let again = Arc::new(Mutex::new(Vec::new()));
    side.add_editor((t, 0), Box::new(Named(again.clone())));
    side.seal_publication();
    publish(&mut side, &tx, s);
    assert_eq!(side.publications.len(), 2, "an update of its own");
    assert_eq!(*again.lock().unwrap(), ["Kick In"], "a new editor in the slot");
}

/// An editor whose plugin keeps its track's name in its state, so each name it is told changes that.
struct KeepsName(bool);

impl PluginEditor for KeepsName {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        false
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
    fn state_changed(&mut self) -> bool {
        std::mem::take(&mut self.0)
    }
    fn set_track_name(&mut self, _name: &str) {
        self.0 = true;
    }
}

/// Opening a session tells every plugin its track's name, which leaves the session unchanged.
#[test]
fn a_state_marked_changed_by_the_first_track_name_is_not_a_change() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let (tx, _rx) = channel();
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    side.add_editor((t, 0), Box::new(KeepsName(false)));
    publish(&mut side, &tx, s.clone());
    assert!(side.changed_states().is_empty(), "the first name belongs to loading the plugin");
    s.track_mut(t).unwrap().name = "Kick In".into();
    publish(&mut side, &tx, s);
    assert_eq!(side.changed_states(), [(t, 0)], "a rename is a change");
}

#[test]
fn a_plugin_that_is_not_installed_is_reported_once() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:does.not.exist"));
    for reported in [vec![((t, 0), PluginTrouble::NotLoaded)], vec![]] {
        side.prepare(&s, &StateGenerations::new());
        assert_eq!(side.take_trouble(&s), reported);
    }
}

#[test]
fn a_plugin_that_would_not_play_anyway_is_reported_once_it_would() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().inactive = true;
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert { active: false, ..Insert::new("clap:does.not.exist") });
    side.prepare(&s, &StateGenerations::new());
    assert_eq!(side.take_trouble(&s), []);
    s.track_mut(t).unwrap().inactive = false;
    assert_eq!(side.take_trouble(&s), [], "the insert is still inactive");
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().active = true;
    side.prepare(&s, &StateGenerations::new());
    assert_eq!(side.take_trouble(&s), [((t, 0), PluginTrouble::NotLoaded)]);
    assert_eq!(side.take_trouble(&s), [], "once");
}

/// A frozen track is heard with the plugins it was rendered with, unless the file of that render is missing.
#[test]
fn a_plugin_of_a_frozen_track_is_reported_once_the_track_plays_live() {
    use soundcraft_model::{ChannelFormat, Insert, SourceAudio, SourceId, TrackKind};
    let source = SourceId(7);
    for rendered in [true, false] {
        let mut side = Side::new(48_000.0, channel().1);
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Mono, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:does.not.exist"));
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:does.not.exist"));
        if rendered {
            let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 480]] };
            s.pool.insert(source, Arc::new(SourceAudio::new(audio)));
        }
        soundcraft_mix::set_frozen_source(&mut s, t, Some(source));
        side.prepare(&s, &StateGenerations::new());
        let mut told = side.take_trouble(&s);
        assert_eq!(told.is_empty(), rendered);
        soundcraft_mix::set_frozen_source(&mut s, t, None);
        side.prepare(&s, &StateGenerations::new());
        told.extend(side.take_trouble(&s));
        told.sort_by_key(|(slot, _)| *slot);
        assert_eq!(told, [((t, 0), PluginTrouble::NotLoaded), ((t, soundcraft_mix::INSTRUMENT_SLOT), PluginTrouble::NotLoaded)], "each once");
    }
}

/// A frozen return plays live while a solo, or a live input on a track that feeds it, can change what reaches it.
#[test]
fn a_plugin_of_a_frozen_return_is_reported_once_the_return_plays_live() {
    use soundcraft_model::{ChannelFormat, Insert, Route, SendSlot, SourceAudio, SourceId, Track, TrackKind};
    let ways: [fn(&mut Track); 2] = [|t| t.mixer.solo = true, |t| t.mixer.input_monitor = true];
    for go_live in ways {
        let mut side = Side::new(48_000.0, channel().1);
        let mut s = soundcraft_model::Session::default();
        let bus = s.add_bus("fx", ChannelFormat::Mono);
        let feeder = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(feeder).unwrap().mixer.sends[0] = Some(SendSlot::new(Route::Bus(bus)));
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        s.track_mut(aux).unwrap().mixer.inserts[0] = Some(Insert::new("clap:does.not.exist"));
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 480]] };
        s.pool.insert(SourceId(7), Arc::new(SourceAudio::new(audio)));
        soundcraft_mix::set_frozen_source(&mut s, aux, Some(SourceId(7)));
        for reported in [vec![], vec![((aux, 0), PluginTrouble::NotLoaded)], vec![]] {
            side.prepare(&s, &StateGenerations::new());
            assert_eq!(side.take_trouble(&s), reported);
            go_live(s.track_mut(feeder).unwrap());
        }
    }
}

#[test]
fn a_plugin_that_left_its_slot_before_it_was_reported_is_not_reported() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    for next in [Some(Insert::new("compressor")), None] {
        let mut side = Side::new(48_000.0, channel().1);
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        for insert in [Some(Insert::new("clap:does.not.exist")), next] {
            s.track_mut(t).unwrap().mixer.inserts[0] = insert;
            side.prepare(&s, &StateGenerations::new());
        }
        assert_eq!(side.take_trouble(&s), []);
    }
}

#[test]
fn with_the_output_gone_only_removed_or_replaced_plugins_are_forgotten() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:kept"));
    s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new("clap:new"));
    // Live instances for a stereo strip; slot 1 held another plugin.
    side.shadow.insert((t, 0), ("clap:kept".into(), 2, true));
    side.shadow.insert((t, 1), ("clap:old".into(), 2, true));
    side.states.insert((t, 0), Box::new(|| Some(b"edited".to_vec())));
    side.states.insert((t, 1), Box::new(|| Some(b"old".to_vec())));
    side.forget_removed(&s);
    assert!(side.shadow.contains_key(&(t, 0)), "only the width changed: still that plugin");
    assert_eq!(side.capture_states(), vec![(t, 0, b"edited".to_vec())], "its unsaved edits can still be saved");
    assert!(!side.shadow.contains_key(&(t, 1)), "replaced by another plugin");
}

#[test]
fn the_silent_clock_hands_its_audio_state_back_when_stopped() {
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut p = Player::silent_clock(shared, tx, rx, 48_000, Arc::new(Mutex::new(Side::new(48_000.0, grx))), gtx);
    let (stop, thread) = p.clock.take().expect("the clock runs");
    assert!(p.returned.try_recv().is_err(), "rendering");
    stop.store(true, Ordering::Relaxed);
    thread.join().unwrap();
    assert!(p.returned.try_recv().is_ok(), "back here to be dropped on this thread");
    drop(p);
}

#[test]
fn side_creates_each_missing_instance_once() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    // Looking up the unknown `clap:` id scans for it: never in the machine's installed plugins.
    soundcraft_clap_host::set_system_folders(false);
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:does.not.exist"));
    s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new("gain"));
    assert!(side.prepare(&s, &StateGenerations::new()).is_empty(), "the plugin is not installed; built-ins stay with the engine");
    assert_eq!(side.shadow.get(&(t, 0)), Some(&("clap:does.not.exist".to_string(), 1, false)));
    assert!(side.prepare(&s, &StateGenerations::new()).is_empty());
    assert_eq!(side.shadow.len(), 1, "failures are remembered, not retried every update");
    s.track_mut(t).unwrap().mixer.inserts[0] = None;
    side.prepare(&s, &StateGenerations::new());
    assert!(side.shadow.is_empty());
}

/// The test CLAP gain's state: its gain, then its mode, as little-endian f64s.
fn gain_state(gain: f64) -> Vec<u8> {
    [gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect()
}

/// What a live instance does to a steady 1.0 on both channels.
fn gain_of(plugin: &mut dyn soundcraft_dsp::Plugin) -> f32 {
    let mut io = vec![vec![1.0_f32; 64]; 2];
    plugin.process(&mut io, 64);
    io[0][32]
}

/// A CLAP or VST3 plugin gets the parameters stored beside its state with a block. That is no change by the user either.
#[test]
fn a_refused_state_is_kept_when_playing_gives_the_plugin_its_stored_parameters() {
    use soundcraft_model::Insert;
    clap_fixture::fixture_dir();
    let (_, mut audio, tx) = tone_session();
    let mut s = audio.session.source().clone();
    let t = s.tracks[0].id;
    let mut ins = Insert::new("clap:org.soundcraft.test.gain");
    ins.set_state_bytes(&[0xff; 16]);
    ins.params.insert("7".into(), 0.5);
    s.tracks[0].mixer.inserts[0] = Some(ins);
    let mut side = Side::new(48_000.0, channel().1);
    let made = side.prepare(&s, &StateGenerations::new());
    side.editors.insert((t, 0), Box::new(Window(false)));
    side.open_editor((t, 0)).unwrap();
    tx.send(Cmd::Session(Arc::new(s), made, None)).unwrap();
    audio.fill(&mut [0.0; 1_024], 2);
    assert_eq!(side.states.get_mut(&(t, 0)).unwrap().save_state(), Some(gain_state(0.5)));
    assert!(side.capture_states().is_empty(), "only played");
    side.states.insert((t, 0), Box::new(|| Some(gain_state(1.5))));
    assert_eq!(side.capture_states(), vec![(t, 0, gain_state(1.5))], "the user's");
}

/// A plugin that takes this many parameter changes with one block, as a hosted one does when its queue is full.
struct FewAtOnce {
    plugin: Box<dyn Plugin>,
    room: usize,
    queue: Vec<(String, f32)>,
    blocks: usize,
}

impl Plugin for FewAtOnce {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.plugin.info()
    }
    fn prepare(&mut self, rate: f32, block: usize, channels: usize) {
        self.plugin.prepare(rate, block, channels);
    }
    fn reset(&mut self) {
        self.plugin.reset();
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.admit_param(id, value) == ParamAdmission::Accepted
    }
    fn admit_param(&mut self, id: &str, value: f32) -> ParamAdmission {
        if self.param(id).is_none() {
            return ParamAdmission::Rejected;
        }
        if self.queue.len() == self.room {
            return ParamAdmission::Retry;
        }
        self.queue.push((id.to_string(), value));
        ParamAdmission::Accepted
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.plugin.param(id)
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {
        self.blocks += 1;
        assert!(self.blocks < 10, "one block after another, for ever");
        for (id, value) in self.queue.drain(..) {
            self.plugin.set_param(&id, value);
        }
    }
}

/// What came with a later block looked like the user's work, and the next save replaced the stored state. A big synth
/// reports hundreds of parameters when a preset is picked in its window.
#[test]
fn a_plugin_that_refused_its_state_gets_all_stored_parameters_when_one_block_takes_only_some() {
    use soundcraft_model::Insert;
    // With no room at all it gets none, and is not asked for ever.
    for room in [0, 1, 2] {
        let (_, audio, _tx) = tone_session();
        let mut s = audio.session.source().clone();
        let mut ins = Insert::new("compressor");
        let stored = [("threshold", -30.0), ("ratio", 7.0), ("attack", 20.0)];
        ins.params.extend(stored.map(|(id, value)| (id.to_string(), value)));
        ins.params.insert("of an older version".into(), 1.0);
        s.tracks[0].mixer.inserts[0] = Some(ins);
        let spec = soundcraft_mix::InstanceSpec { track: s.tracks[0].id, slot: 0, id: "compressor".into(), ch: 2, state: None, impulse: None };
        let mut plugin = FewAtOnce { plugin: soundcraft_dsp::create("compressor").unwrap(), room, queue: Vec::new(), blocks: 0 };
        callback::play_stored_params(&mut plugin, &s, &spec);
        let has = stored.iter().filter(|(id, value)| plugin.param(id) == Some(*value)).count();
        assert_eq!(has, if room == 0 { 0 } else { stored.len() }, "{room} at once");
    }
}

/// FredApps' case on #659: a slot's instance held state A, was edited to B (read back and stored),
/// and then another insert's state A is copied onto the slot. The copy must win: the slot gets an
/// instance playing A, and the next read stores A, not B, though A is a state it held before.
#[test]
fn a_state_given_on_purpose_replaces_the_live_instance_even_when_it_held_those_bytes_before() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let (a, b) = (gain_state(0.5), gain_state(1.5));
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let store = |s: &mut soundcraft_model::Session, state: &[u8]| {
        let mut ins = Insert::new("clap:org.soundcraft.test.gain");
        ins.set_state_bytes(state);
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    };
    let mut gens = StateGenerations::from([((t, 0), 1)]);
    store(&mut s, &a);
    let mut live = side.prepare(&s, &gens).pop().expect("the test plugin loads").plugin;
    let at_a = gain_of(live.as_mut());

    // Edited in its editor to B; B is read back and stored on the insert under the same generation.
    assert!(live.set_param("7", 1.5));
    let at_b = gain_of(live.as_mut());
    assert!(at_b > at_a);
    assert_eq!(side.capture_states(), vec![(t, 0, b.clone())]);
    store(&mut s, &b);
    assert!(side.prepare(&s, &gens).is_empty(), "its own state read back keeps the live instance");

    // Another insert's A copied onto the slot: a new generation, with bytes this instance once had.
    store(&mut s, &a);
    gens.insert((t, 0), 2);
    let mut copy = side.prepare(&s, &gens).pop().expect("the copy gets its own instance").plugin;
    assert!((gain_of(copy.as_mut()) - at_a).abs() < 1e-6, "the slot plays the copied settings");
    assert_eq!(side.capture_states(), vec![(t, 0, a)], "the next read stores the copy's state, not B");
}

/// A plugin kept switched off after a crash gets no instance, and gets one with its settings once it is let go.
#[test]
fn a_held_plugin_is_made_with_its_state_once_it_is_released() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold, release};
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    // Holds are for the whole process: a plugin no other test here loads.
    let name = "Fixture Synth";
    hold(&[Note { plugin: name.into(), format: "CLAP".into(), action: Action::SetUp }]);
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:org.soundcraft.test.synth"));
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:does.not.exist"));
    assert!(side.prepare(&s, &Default::default()).is_empty() && side.prepare(&s, &Default::default()).is_empty());
    assert!(release("CLAP", name));
    assert_eq!(side.prepare(&s, &Default::default()).len(), 1, "though nothing in the session changed");
    assert!(side.prepare(&s, &Default::default()).is_empty(), "once");
}

/// A plugin that was still being tried in a helper process when the session was sent is made the next time it is.
#[test]
fn a_plugin_that_was_being_tried_is_made_the_next_time() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    // As the player leaves the slot when the plugin isn't there yet.
    side.shadow.insert((t, 0), ("clap:org.soundcraft.test.gain".into(), 2, false));
    side.waiting.insert((t, 0));
    let gens = StateGenerations::new();
    assert_eq!(side.generation((t, 0)), None);
    assert_eq!(side.prepare(&s, &gens).len(), 1, "made though nothing in the session changed");
    assert!(side.generation((t, 0)).is_some());
    assert!(side.prepare(&s, &gens).is_empty(), "and then kept");
}

/// Opening a session full of plugins makes one of them per turn of the window's thread. What the user puts in or
/// changes meanwhile isn't put off.
#[test]
fn a_session_full_of_plugins_is_loaded_one_plugin_per_turn() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let mut side = Side::new(48_000.0, channel().1);
    (side.by_turns, side.replaced) = (true, true);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    for slot in 0..3 {
        s.track_mut(t).unwrap().mixer.inserts[slot] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    }
    let gens = StateGenerations::new();
    let mut made = Vec::new();
    for _ in 0..3 {
        soundcraft_dsp::load_turn::begin();
        made.push(side.prepare(&s, &gens).len());
        assert!(side.prepare(&s, &gens).is_empty(), "not another one in the same turn");
    }
    assert_eq!((made, side.waiting.len()), (vec![1, 1, 1], 0));
    for slot in 3..5 {
        s.track_mut(t).unwrap().mixer.inserts[slot] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    }
    soundcraft_dsp::load_turn::begin();
    assert_eq!(side.prepare(&s, &gens).len(), 2, "new ones are made at once");
    s.track_mut(t).unwrap().format = ChannelFormat::Stereo;
    soundcraft_dsp::load_turn::begin();
    assert_eq!(side.prepare(&s, &gens).len(), 5, "live ones are replaced at once");
    // Another session with the same plugins in the same slots.
    side.replaced = true;
    let gens = (0..5).map(|slot| ((t, slot), 1)).collect();
    soundcraft_dsp::load_turn::begin();
    assert_eq!(side.prepare(&s, &gens).len(), 1);
    assert_eq!(side.waiting.len(), 4);
}

/// A slot given a new state whose new instance can't be made: the audio thread, which still runs
/// an instance of the same plugin there, is told to stop playing it.
#[test]
fn a_new_instance_that_cannot_be_made_unloads_the_old_one() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    // Looking up the unknown `clap:` id scans for it: never in the machine's installed plugins.
    soundcraft_clap_host::set_system_folders(false);
    let id = "clap:org.soundcraft.test.not-installed";
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(id));
    // An instance of this plugin is live there (as one would be before it went missing).
    side.shadow.insert((t, 0), (id.to_string(), 2, true));
    side.prepare(&s, &StateGenerations::from([((t, 0), 1)]));
    assert_eq!(side.take_failed(), vec![(t, 0)]);
    // Never made, nothing to unload.
    side.prepare(&s, &StateGenerations::from([((t, 0), 2)]));
    assert!(side.take_failed().is_empty());
}

/// A track made wider or narrower gets its plugins again at the new width. They go on from the
/// state they had, also what a plugin never said it changed; a state given to the slot on
/// purpose still wins.
#[test]
fn a_plugin_made_again_at_another_width_keeps_the_settings_it_plays_with() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let (stored, live_state) = (gain_state(0.5), gain_state(1.5));
    for (generation, want) in [(1, &live_state), (2, &stored)] {
        let mut side = Side::new(48_000.0, channel().1);
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let mut ins = Insert::new("clap:org.soundcraft.test.gain");
        ins.set_state_bytes(&stored);
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        let mut live = side.prepare(&s, &StateGenerations::from([((t, 0), 1)])).pop().expect("the test plugin loads").plugin;
        assert!(live.set_param("7", 1.5));
        gain_of(live.as_mut());
        s.track_mut(t).unwrap().format = ChannelFormat::Mono;
        let made = side.prepare(&s, &StateGenerations::from([((t, 0), generation)]));
        assert_eq!(made.len(), 1, "it is made again for the new width");
        assert_eq!(&side.capture_states(), &vec![(t, 0, want.clone())], "generation {generation}");
    }
}

/// The knob values that are in the settings of now are not sent to the plugin made again for
/// another width: sending one can change the sound of a plugin that saves it another way.
#[test]
fn a_plugin_made_again_at_another_width_has_the_values_it_played_with() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut ins = Insert::new("clap:org.soundcraft.test.gain");
    ins.set_state_bytes(&gain_state(0.5));
    ins.params.insert("7".into(), 1.5);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    let gens = StateGenerations::from([((t, 0), 1)]);
    let has = |side: &Side| side.values.get(&(t, 0)).unwrap().played();
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read()));
    assert!(has(&side).is_empty(), "the stored state is from before the knob was turned");
    tx.send(Cmd::Play { from: 0, end: None, looped: None, id: 0 }).unwrap();
    for _ in 0..4 {
        st.fill(&mut [0.0; 2 * BLOCK], 2);
    }
    assert_eq!(has(&side), [("7", 1.5)]);
    s.track_mut(t).unwrap().format = ChannelFormat::Mono;
    assert!(side.publish_session(&tx, Arc::new(s), &gens, None, &mut |_, read| read()));
    assert_eq!(has(&side), [("7", 1.5)], "made again, from the settings of now");
}

/// Those settings can hold another value than the one stored, as one automation left there: the
/// plugin made again is still sent the stored one, although the session notes that the state it
/// stores holds that.
#[test]
fn a_plugin_made_again_at_another_width_is_sent_the_stored_value_automation_moved_it_from() {
    use soundcraft_model::{AutoParam, AutomationLane, ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let mut side = Side::new(48_000.0, channel().1);
    let mut mix = soundcraft_mix::MixEngine::new(48_000.0, 64);
    mix.set_external_instances(true);
    let mut out = vec![vec![0.0_f32; 64]; 2];
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut ins = Insert::new("clap:org.soundcraft.test.gain");
    ins.set_state_bytes(&gain_state(0.5));
    ins.params.insert("7".into(), 0.5);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    let flag = soundcraft_mix::settled_flag(&s, t, 0, |_| Some(0.5)).unwrap();
    soundcraft_mix::note_settled(&mut s, &flag);
    let mut play = |side: &mut Side, s: &soundcraft_model::Session| {
        mix.adopt(side.prepare(s, &StateGenerations::new()));
        mix.sync(s);
        mix.render(s, 0, 64, &mut out);
        side.capture_states()
    };
    let mut lane = AutomationLane::new(AutoParam::Plugin { slot: 0, param: "7".into() });
    lane.set_point(0, 1.5);
    s.track_mut(t).unwrap().automation = vec![lane];
    assert_eq!(play(&mut side, &s), vec![(t, 0, gain_state(1.5))], "automation moves the plugin");
    s.track_mut(t).unwrap().automation.clear();
    s.track_mut(t).unwrap().format = ChannelFormat::Mono;
    assert_eq!(play(&mut side, &s), vec![(t, 0, gain_state(0.5))], "the stored value is back");
}

/// A plugin inserted, moved from its window and undone before the next callback has its own value too.
#[test]
fn a_first_move_undone_in_the_callback_that_brings_the_plugin_goes_back() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    struct Windowed(Arc<Mutex<f32>>);
    impl Plugin for Windowed {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            soundcraft_dsp::plugin_info("gain").unwrap()
        }
        fn prepare(&mut self, _sr: f32, _mb: usize, _ch: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, _id: &str, v: f32) -> bool {
            *self.0.lock().unwrap() = v;
            true
        }
        fn param(&self, _id: &str) -> Option<f32> {
            Some(0.5)
        }
        fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}
    }
    for one_callback in [false, true] {
        let (tx, rx) = channel();
        let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, channel().0);
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.fake"));
        let has = Arc::new(Mutex::new(0.5));
        let plugin = Box::new(Windowed(Arc::clone(&has)));
        let made = PreparedInstance { track: t, slot: 0, id: "clap:test.fake".into(), ch: 2, plugin, values: None };
        let publication = callback::Publication::bringing(Arc::new(s), vec![made]);
        tx.send(Cmd::Publish(Arc::new(Mutex::new(publication)))).unwrap();
        if !one_callback {
            st.fill(&mut [0.0; 2 * BLOCK], 2);
        }
        *has.lock().unwrap() = -7.0;
        tx.send(Cmd::GiveOwn(t, 0, "gain")).unwrap();
        st.fill(&mut [0.0; 2 * BLOCK], 2);
        assert_eq!(*has.lock().unwrap(), 0.5, "one callback: {one_callback}");
    }
}

/// The first move of a knob, then the audio device opened again (twice) or another width: the new
/// instance is made from settings that hold the moved value, and Undo still gives the plugin the
/// value it had before. So it does when the device was gone at the move and nothing played it.
#[test]
fn a_first_move_undone_after_the_plugin_was_made_again_goes_back_to_its_own_value() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let (own, moved) = (gain_state(0.5), gain_state(1.5));
    for (case, (reopened, played)) in [(true, true), (true, false), (false, true)].into_iter().enumerate() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let gens = StateGenerations::from([((t, 0), 1)]);
        let mut ins = Insert::new("clap:org.soundcraft.test.gain");
        ins.set_state_bytes(&own);
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        let insert = |s: &mut Session, f: &dyn Fn(&mut Insert)| f(s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap());
        let open = || {
            let ((tx, rx), (gtx, grx)) = (channel(), channel());
            (tx, Side::new(48_000.0, grx), AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx))
        };
        let block = |st: &mut AudioState| (0..2).for_each(|_| st.fill(&mut [0.0; 2 * BLOCK], 2));
        let (mut tx, mut side, mut st) = open();
        side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read());
        block(&mut st);
        insert(&mut s, &|i| i.params.extend([("7".into(), 1.5)]));
        if played {
            side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read());
            tx.send(Cmd::Play { from: 0, end: None, looped: None, id: 0 }).unwrap();
            block(&mut st);
            assert_eq!(side.capture_states(), [(t, 0, moved.clone())], "case {case}: moved");
        }
        if reopened {
            insert(&mut s, &|i| i.set_state_bytes(&moved));
            for _ in 0..2 {
                let before = side.own_values();
                (tx, side, st) = open();
                side.own_before = before;
                side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read());
                side.own_before = OwnValues::default();
                block(&mut st);
            }
        } else {
            s.track_mut(t).unwrap().format = ChannelFormat::Mono;
            side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read());
            block(&mut st);
        }
        assert_eq!(side.capture_states(), [(t, 0, moved.clone())], "case {case}: made again");
        // As the window does on Undo.
        insert(&mut s, &|i| i.params.clear());
        tx.send(Cmd::GiveOwn(t, 0, "7")).unwrap();
        side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read());
        tx.send(Cmd::Play { from: 0, end: None, looped: None, id: 0 }).unwrap();
        block(&mut st);
        assert_eq!(side.capture_states(), [(t, 0, own.clone())], "case {case}: undone");
    }
}

/// What the user changed in a plugin that had refused its stored state goes on when the track's width changes, though no
/// save has read it yet. A plugin nobody changed gets the stored state again.
#[test]
fn a_width_change_keeps_what_was_changed_in_a_plugin_that_refused_its_state() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    for edited in [false, true] {
        let mut side = Side::new(48_000.0, channel().1);
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let mut ins = Insert::new("clap:org.soundcraft.test.gain");
        ins.set_state_bytes(&[0xff; 16]);
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        let gens = StateGenerations::new();
        let mut live = side.prepare(&s, &gens).pop().unwrap().plugin;
        side.editors.insert((t, 0), Box::new(Window(false)));
        side.open_editor((t, 0)).unwrap();
        if edited {
            assert!(live.set_param("7", 1.5));
            gain_of(live.as_mut());
        }
        s.track_mut(t).unwrap().format = ChannelFormat::Mono;
        let made = side.prepare(&s, &gens);
        assert_eq!(made.len(), 1);
        let expected = edited.then(|| (t, 0, gain_state(1.5)));
        assert_eq!(side.capture_states().pop(), expected, "edited: {edited}");
    }
}

/// The settings of now go to the plugin made again for another width; when it refuses them, it
/// starts from what the session holds, as it would have without them: that state, or its defaults.
#[test]
fn a_plugin_that_refuses_its_settings_of_now_at_another_width_starts_from_the_stored_state() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    for stored in [Some(gain_state(0.5)), None] {
        let mut side = Side::new(48_000.0, channel().1);
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let mut ins = Insert::new("clap:org.soundcraft.test.gain");
        ins.set_state_bytes(stored.as_deref().unwrap_or_default());
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        let gens = StateGenerations::from([((t, 0), 1)]);
        let _live = side.prepare(&s, &gens);
        let started_with = side.capture_states();
        assert_eq!(started_with.len(), 1, "the test plugin loads");
        side.states.insert((t, 0), Box::new(|| Some(vec![0xff; 16])));
        s.track_mut(t).unwrap().format = ChannelFormat::Mono;
        let made = side.prepare(&s, &gens);
        assert_eq!(made.len(), 1, "it is made again for the new width");
        assert!(!side.refused.contains_key(&(t, 0)), "what the session holds was accepted: {stored:?}");
        assert_eq!(side.capture_states(), started_with, "{stored:?}");
    }
}

#[test]
fn side_makes_a_reverb_again_for_each_response_it_is_given() {
    use soundcraft_model::{ChannelFormat, Insert, SourceAudio, SourceId, TrackKind};
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let audio = || std::sync::Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![1.0; 8]] }));
    s.pool.insert(SourceId(1), audio());
    s.pool.insert(SourceId(2), audio());
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("ir_reverb"));
    let made = side.prepare(&s, &Default::default());
    assert_eq!(
        made.iter().map(|p| (p.track, p.slot, p.id.as_str())).collect::<Vec<_>>(),
        vec![(t, 0, "ir_reverb")],
        "made here even without a response"
    );
    assert!(side.prepare(&s, &Default::default()).is_empty());
    let respond = |s: &mut soundcraft_model::Session, id| s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().sample = id;
    respond(&mut s, Some(SourceId(1)));
    assert_eq!(side.prepare(&s, &Default::default()).len(), 1);
    assert!(side.prepare(&s, &Default::default()).is_empty(), "the same response is not worked out twice");
    respond(&mut s, Some(SourceId(2)));
    assert_eq!(side.prepare(&s, &Default::default()).len(), 1);
    // Other audio under the same source id (another session opened): made again.
    s.pool.insert(SourceId(2), audio());
    assert_eq!(side.prepare(&s, &Default::default()).len(), 1);
    assert!(side.prepare(&s, &Default::default()).is_empty());
    // A response whose audio is not there: a reverb with none, which passes the track.
    respond(&mut s, Some(SourceId(3)));
    assert_eq!(side.prepare(&s, &Default::default()).len(), 1);
    assert!(side.prepare(&s, &Default::default()).is_empty());
    respond(&mut s, Some(SourceId(2)));
    assert_eq!(side.prepare(&s, &Default::default()).len(), 1, "given a response again, it is made again");
    // Cleared: a reverb without a response is made here too, so the one that goes is freed here.
    respond(&mut s, None);
    assert_eq!(side.prepare(&s, &Default::default()).len(), 1);
    assert!(side.prepare(&s, &Default::default()).is_empty());
    s.track_mut(t).unwrap().mixer.inserts[0] = None;
    side.prepare(&s, &Default::default());
    assert!(side.shadow.is_empty());
}

/// Saving what a live plugin already holds keeps it running. Copying another state onto it
/// or undoing the copy makes the same plugin take the replacement state.
#[test]
fn a_slot_keeps_its_instance_until_the_stored_state_is_a_different_one() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let k = (t, 0);
    let id = soundcraft_dsp::plugins::captured_amp::INFO.id;
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(id));
    let set_state = |s: &mut soundcraft_model::Session, state: &[u8]| {
        s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().set_state_bytes(state);
    };

    let mut gens = StateGenerations::new();
    assert_eq!(side.prepare(&s, &gens).len(), 1);
    assert!(side.prepare(&s, &gens).is_empty(), "a slot that still has no state keeps its instance");
    set_state(&mut s, &[]);
    assert!(side.prepare(&s, &gens).is_empty(), "no bytes and no state are the same thing");
    side.states.insert(k, Box::new(|| Some(b"live".to_vec())));
    let captured = side.capture_states();
    set_state(&mut s, &captured[0].2);
    assert!(side.prepare(&s, &gens).is_empty(), "saving the live state keeps the instance");
    assert!(!side.holds(k, Some((id, 1, 0))), "another channel count needs a new instance");

    set_state(&mut s, b"copied");
    gens.insert(k, 1);
    assert_eq!(side.prepare(&s, &gens).len(), 1, "a copied state needs a new instance");
    assert_eq!(side.generation(k), Some(1));

    set_state(&mut s, &captured[0].2);
    gens.clear();
    assert_eq!(side.prepare(&s, &gens).len(), 1, "undo reloads the earlier instance state");
    assert_eq!(side.generation(k), Some(0));
}

/// A plugin that could not be made records no state: saying the slot has one would stop the next
/// attempt from ever applying it.
#[test]
fn a_slot_whose_plugin_could_not_be_made_records_no_state() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut ins = Insert::new("clap:does.not.exist");
    ins.set_state_bytes(b"first");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    assert!(side.prepare(&s, &StateGenerations::from([((t, 0), 1)])).is_empty());
    assert_eq!(side.generation((t, 0)), None, "nothing was made, so nothing has this state");
}

#[test]
fn replaced_sessions_are_freed_on_the_ui_thread() {
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut st = AudioState::new(rx, shared, Arc::new(soundcraft_model::Session::default()), 48_000.0, gtx);
    let mut side = Side::new(48_000.0, grx);
    side.return_old_sessions(&tx);
    let mut out = vec![0.0f32; 256];
    let mut watched = Vec::new();
    for _ in 0..3 * OLD_SESSIONS {
        let s = Arc::new(soundcraft_model::Session::default());
        watched.push(Arc::downgrade(&s));
        side.collect_garbage();
        tx.send(Cmd::Session(s, Vec::new(), None)).unwrap();
        st.fill(&mut out, 2);
        let replaced = watched.len().checked_sub(2).and_then(|i| watched.get(i));
        assert!(replaced.is_none_or(|w| w.strong_count() == 1), "freed on the audio thread");
    }
    side.collect_garbage();
    assert_eq!(watched.iter().filter(|w| w.strong_count() > 0).count(), 1, "only the live snapshot is left");
}

#[test]
fn looping_wraps() {
    let s = Arc::new(soundcraft_model::Session::default());
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), s, 48_000.0, channel().0);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 1000)) }).unwrap();
    let mut out = vec![0.0f32; 20_000];
    st.fill(&mut out, 2);
    let p = shared.position.load(Ordering::Relaxed);
    assert!(p <= 1000, "position {p} should stay inside the loop");
    assert!(shared.playing.load(Ordering::Relaxed));
}

/// Playback started before a loop (its pre-roll) plays up to the loop end once, then goes round
/// the loop alone: it never comes back to where it started.
#[test]
fn playing_from_before_a_loop_reaches_its_end_then_stays_inside_it() {
    let s = Arc::new(soundcraft_model::Session::default());
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), s, 48_000.0, channel().0);
    let lp = Range::new(4096, 8192);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(lp) }).unwrap();
    let mut out = vec![0.0f32; 2 * 256];
    let mut seen = Vec::new();
    for _ in 0..100 {
        st.fill(&mut out, 2);
        seen.push(shared.position.load(Ordering::Relaxed));
    }
    assert!(seen[0] < lp.start, "the lead-in before the loop plays: {}", seen[0]);
    let first_round = seen.iter().position(|&p| p > lp.start).unwrap();
    let wrap = seen.windows(2).position(|w| w[1] < w[0]).map(|i| i + 1).expect("the loop goes round");
    // The position is reported per callback of 256 frames, from blocks of up to 512.
    assert!(first_round < wrap && seen[wrap - 1] <= lp.end && seen[wrap - 1] + 512 >= lp.end, "the first pass reaches the loop end: {seen:?}");
    assert!(seen[wrap..].iter().all(|&p| p >= lp.start && p <= lp.end), "every later round stays inside the loop: {seen:?}");
}

#[test]
fn locate_while_playing_drops_the_old_position_audio() {
    use soundcraft_model::{ChannelFormat, Clip, Insert, SourceAudio, SourceId, TrackKind};
    for (plugin, params) in [("compressor", &[("lookahead", 5.0), ("ratio", 1.0)][..]), ("room_reverb", &[][..])] {
        let mut s = soundcraft_model::Session::default();
        s.edit.click = false;
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.pool.insert(SourceId(5), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4800]] })));
        let id = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "x", SourceId(5), 0, 0, 4800));
        let mut ins = Insert::new(plugin);
        for (k, v) in params {
            ins.params.insert((*k).into(), *v);
        }
        tr.mixer.inserts[0] = Some(ins);
        let shared = Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            ringing: AtomicBool::new(false),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            event_start: AtomicI64::new(i64::MIN),
            output_latency: Default::default(),
            probe: Default::default(),
            one_device: AtomicBool::new(true),
            moved: Default::default(),
            heard: Default::default(),
            audition: Default::default(),
            preview: Default::default(),
            unplayable: Default::default(),
            held: Default::default(),
        });
        let (tx, rx) = channel();
        let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, channel().0);
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        let mut out = vec![0.0f32; 2 * 512];
        let mut before = 0.0f32;
        for _ in 0..9 {
            st.fill(&mut out, 2);
            before = out.iter().fold(before, |m, x| m.max(x.abs()));
        }
        assert!(before > 0.1, "{plugin}: the clip plays before the locate");
        tx.send(Cmd::Locate(1_000_000)).unwrap();
        for _ in 0..8 {
            st.fill(&mut out, 2);
            assert!(out.iter().all(|x| x.abs() < 1e-6), "{plugin}: audio from before the locate");
        }
    }
}

/// Stop, back to the session start and Play again (#2011): no effect on the track carries what
/// it held from the last pass into the new one. The clip lies past the start, so anything heard
/// at the start is left over.
#[test]
fn play_again_from_the_start_hears_nothing_of_the_last_pass() {
    use soundcraft_model::{ChannelFormat, Clip, Insert, SourceAudio, SourceId, TrackKind};
    let tone: Vec<f32> = (0..9600).map(|i| 0.5 * (i as f32 * 0.07).sin()).collect();
    let effects = soundcraft_dsp::plugins().iter().filter(|i| !i.is_instrument && !soundcraft_dsp::is_generator(i.id));
    let mut compared = 0;
    for info in effects {
        let mut s = soundcraft_model::Session::default();
        s.edit.click = false;
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.pool.insert(SourceId(5), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone.clone()] })));
        let id = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "x", SourceId(5), 0, 48_000, 9600));
        tr.mixer.inserts[0] = Some(Insert::new(info.id));
        let shared = Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            ringing: AtomicBool::new(false),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            event_start: AtomicI64::new(i64::MIN),
            output_latency: Default::default(),
            probe: Default::default(),
            one_device: AtomicBool::new(true),
            moved: Default::default(),
            heard: Default::default(),
            audition: Default::default(),
            preview: Default::default(),
            unplayable: Default::default(),
            held: Default::default(),
        });
        let (tx, rx) = channel();
        let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, channel().0);
        let mut out = vec![0.0f32; 2 * 512];
        // A fresh start is the reference: what the effect makes of silence on its own.
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        let mut fresh = Vec::new();
        for _ in 0..8 {
            st.fill(&mut out, 2);
            fresh.extend_from_slice(&out);
        }
        tx.send(Cmd::Stop).unwrap();
        tx.send(Cmd::Locate(48_000)).unwrap();
        tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
        let mut heard = 0.0f32;
        for _ in 0..20 {
            st.fill(&mut out, 2);
            heard = out.iter().fold(heard, |m, x| m.max(x.abs()));
        }
        if heard < 0.01 {
            continue; // this effect passes nothing of the fixture through
        }
        compared += 1;
        tx.send(Cmd::Stop).unwrap();
        st.fill(&mut out, 2);
        tx.send(Cmd::Locate(0)).unwrap();
        st.fill(&mut out, 2);
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        for (b, want) in fresh.chunks(out.len()).enumerate() {
            st.fill(&mut out, 2);
            let left = out.iter().zip(want).fold(0.0f32, |m, (x, w)| m.max((x - w).abs()));
            assert!(left < 1e-4, "{}: block {b} from the start carries {left} of the last pass", info.id);
        }
    }
    assert!(compared > 5, "the sweep compares the built-in effects ({compared} pass the fixture through)");
}

/// The input goes on at `level`, a callback of `frames` before each callback, until the monitor
/// starts (it waits for a reserve first): the first callback that is not silent.
fn first_heard(st: &mut AudioState, ring: &record::InputRing, level: f32, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; frames * 2];
    for _ in 0..32 {
        ring.push(&vec![level; frames]);
        st.fill(&mut out, 2);
        if out.iter().any(|x| x.abs() > 1e-6) {
            return out;
        }
    }
    panic!("the input is never heard");
}

/// A plugin that has to start before its first block after a reset, as a VST3 one does. Counts the
/// starts that a block had to do, and those done ahead of one.
struct Starts {
    plugin: Box<dyn Plugin>,
    ready: bool,
    processed: bool,
    in_block: Arc<AtomicU32>,
    ahead: Arc<AtomicU32>,
}

impl Plugin for Starts {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.plugin.info()
    }
    fn prepare(&mut self, rate: f32, block: usize, channels: usize) {
        self.plugin.prepare(rate, block, channels);
    }
    /// Keeps it started when it has not processed since.
    fn reset(&mut self) {
        self.ready &= !std::mem::take(&mut self.processed);
    }
    fn start_ahead(&mut self) -> bool {
        let starts = !std::mem::replace(&mut self.ready, true);
        self.ahead.fetch_add(u32::from(starts), Ordering::Relaxed);
        starts
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.plugin.set_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.plugin.param(id)
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {
        if !std::mem::replace(&mut self.ready, true) {
            self.in_block.fetch_add(1, Ordering::Relaxed);
        }
        self.processed = true;
    }
}

/// Play resets every plugin. When they all had to start in the first block, that block came too
/// late in a session with many of them (#4065): they start while stopped, one per callback, so
/// that no callback has to start them all.
#[test]
fn plugins_start_again_while_stopped_and_not_all_in_one_callback() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    const PLUGINS: u32 = 5;
    let (_, mut st, tx) = tone_session();
    let in_block = Arc::new(AtomicU32::new(0));
    let mut s = soundcraft_model::Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut made = Vec::new();
    for slot in 0..PLUGINS as usize {
        s.track_mut(t).unwrap().mixer.inserts[slot] = Some(Insert::new("clap:test.fake"));
        let plugin = Box::new(Starts {
            plugin: soundcraft_dsp::create("gain").unwrap(),
            ready: false,
            processed: false,
            in_block: Arc::clone(&in_block),
            ahead: Arc::default(),
        });
        made.push(PreparedInstance { track: t, slot, id: "clap:test.fake".into(), ch: 2, plugin, values: None });
    }
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::CutTails).unwrap();
    tx.send(Cmd::Session(Arc::new(s), made, None)).unwrap();
    let mut out = vec![0.0f32; 2 * 128];
    // How many the first pass after `stopped` callbacks at rest has to start itself. As in a real
    // stop, the plugins are reset when it comes and have played before.
    let mut left_after = |stopped: u32| {
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        st.fill(&mut out, 2);
        tx.send(Cmd::Stop).unwrap();
        tx.send(Cmd::CutTails).unwrap();
        for _ in 0..stopped {
            st.fill(&mut out, 2);
        }
        in_block.store(0, Ordering::Relaxed);
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        st.fill(&mut out, 2);
        let left = in_block.load(Ordering::Relaxed);
        tx.send(Cmd::Stop).unwrap();
        left
    };
    assert_eq!(left_after(0), PLUGINS, "the fixture's plugins play, and start in the block if nothing did it before");
    let some = left_after(2);
    assert!(some > 0 && some < PLUGINS, "a short stop starts some of them, not all at once: {some} left");
    assert_eq!(left_after(PLUGINS), 0);
}
/// A plugin that no block runs is not started ahead of one either: starting it can take long.
#[test]
fn a_plugin_out_of_the_signal_path_does_not_start_while_stopped() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let started = |change: fn(&mut soundcraft_model::Track)| {
        let (_, mut st, tx) = tone_session();
        let ahead = Arc::new(AtomicU32::new(0));
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let track = s.track_mut(t).unwrap();
        track.mixer.inserts[0] = Some(Insert::new("clap:test.fake"));
        change(track);
        let plugin = soundcraft_dsp::create("gain").unwrap();
        let plugin = Box::new(Starts { plugin, ready: false, processed: false, in_block: Arc::default(), ahead: Arc::clone(&ahead) });
        tx.send(Cmd::Stop).unwrap();
        tx.send(Cmd::CutTails).unwrap();
        tx.send(Cmd::Session(
            Arc::new(s),
            vec![PreparedInstance { track: t, slot: 0, id: "clap:test.fake".into(), ch: 2, plugin, values: None }],
            None,
        ))
        .unwrap();
        for _ in 0..3 {
            st.fill(&mut [0.0; 256], 2);
        }
        ahead.load(Ordering::Relaxed) > 0
    };
    assert!(started(|_| {}));
    assert!(!started(|t| t.mixer.inserts[0].as_mut().unwrap().bypass = true), "bypassed");
    assert!(!started(|t| t.mixer.inserts[0].as_mut().unwrap().active = false), "inactive");
    assert!(!started(|t| t.inactive = true), "on an inactive track");
    assert!(!started(|t| t.kind = TrackKind::Vca), "on a VCA track, which runs no plugin");
}

/// Only an Instrument or MIDI track renders its instrument, so an instrument that a session file
/// gives another kind of track is not started ahead either.
#[test]
fn an_instrument_on_a_track_that_renders_none_does_not_start_while_stopped() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let started = |kind: TrackKind| {
        let (_, mut st, tx) = tone_session();
        let ahead = Arc::new(AtomicU32::new(0));
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(kind, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.fake"));
        let plugin = soundcraft_dsp::create("gain").unwrap();
        let plugin = Box::new(Starts { plugin, ready: false, processed: false, in_block: Arc::default(), ahead: Arc::clone(&ahead) });
        let slot = soundcraft_mix::INSTRUMENT_SLOT;
        tx.send(Cmd::Stop).unwrap();
        tx.send(Cmd::CutTails).unwrap();
        tx.send(Cmd::Session(Arc::new(s), vec![PreparedInstance { track: t, slot, id: "clap:test.fake".into(), ch: 2, plugin, values: None }], None))
            .unwrap();
        for _ in 0..3 {
            st.fill(&mut [0.0; 256], 2);
        }
        ahead.load(Ordering::Relaxed) > 0
    };
    assert!(started(TrackKind::Instrument));
    assert!(started(TrackKind::Midi));
    assert!(!started(TrackKind::Audio), "on an audio track");
    assert!(!started(TrackKind::Aux), "on an aux track");
}

/// An instrument with an edit waiting from its window, as a VST3 one is when it was reset: flushing
/// the edit starts it, as a block would.
struct Flushing {
    plugin: Box<dyn Plugin>,
    ready: bool,
    flushes: Arc<AtomicU32>,
    starts: Arc<AtomicU32>,
}

impl Plugin for Flushing {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.plugin.info()
    }
    fn prepare(&mut self, rate: f32, block: usize, channels: usize) {
        self.plugin.prepare(rate, block, channels);
    }
    fn reset(&mut self) {}
    fn start_ahead(&mut self) -> bool {
        let starts = !std::mem::replace(&mut self.ready, true);
        self.starts.fetch_add(u32::from(starts), Ordering::Relaxed);
        starts
    }
    fn flush_edits(&mut self) -> bool {
        self.flushes.fetch_add(1, Ordering::Relaxed);
        self.start_ahead()
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.plugin.set_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.plugin.param(id)
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
}

/// While the plugins start one by one, the edits made in an instrument's window still reach it in
/// every stopped callback (a state read then finds them), and the start ahead adds none to a
/// callback in which the flush started a plugin. Here one instrument is flushed, so a callback
/// starts at most one plugin.
#[test]
fn edits_from_a_window_are_flushed_in_every_stopped_callback_while_plugins_start_ahead() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let (_, mut st, tx) = tone_session();
    let (flushes, starts) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.fake"));
    let mut made = Vec::new();
    for slot in [soundcraft_mix::INSTRUMENT_SLOT, 0, 1, 2] {
        if slot != soundcraft_mix::INSTRUMENT_SLOT {
            s.track_mut(t).unwrap().mixer.inserts[slot] = Some(Insert::new("clap:test.fake"));
        }
        let plugin = Box::new(Flushing {
            plugin: soundcraft_dsp::create("gain").unwrap(),
            ready: false,
            flushes: Arc::clone(&flushes),
            starts: Arc::clone(&starts),
        });
        made.push(PreparedInstance { track: t, slot, id: "clap:test.fake".into(), ch: 2, plugin, values: None });
    }
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::CutTails).unwrap();
    tx.send(Cmd::Session(Arc::new(s), made, None)).unwrap();
    let mut out = [0.0f32; 256];
    st.fill(&mut out, 2);
    let (mut last_flushes, mut last_starts) = (flushes.load(Ordering::Relaxed), starts.load(Ordering::Relaxed));
    for _ in 0..6 {
        st.fill(&mut out, 2);
        let (f, n) = (flushes.load(Ordering::Relaxed), starts.load(Ordering::Relaxed));
        assert_eq!(f, last_flushes + 1, "the edit is flushed in this callback");
        assert!(n <= last_starts + 1, "at most one plugin starts in a callback: {last_starts} then {n}");
        (last_flushes, last_starts) = (f, n);
    }
    assert_eq!(last_starts, 4, "they all started in the end");
}

#[test]
fn only_input_monitored_tracks_are_heard_and_metered_after_playback_stops() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.record_arm = true;
    s.track_mut(t).unwrap().mixer.input = soundcraft_model::Route::Hardware("In 1".into());
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, channel().0);
    let ring = record::InputRing::new(1, 48_000);
    tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: Some(1000), looped: None }).unwrap();
    let mut out = vec![0.0f32; 4096];
    st.fill(&mut out, 2);
    assert!(!shared.playing.load(Ordering::Relaxed));
    // The input keeps coming: fewer than three blocks are not enough to start reading from.
    for _ in 0..3 {
        ring.push(&[0.5; 4096]);
    }
    st.fill(&mut out, 2);
    assert!(out.iter().all(|x| x.abs() < 1e-6), "armed alone: the input is not heard (#42)");
    assert!(shared.meters.lock().unwrap().tracks.get(&t).is_none_or(|m| m.peak[0] < 1e-6), "nor metered");
    let mut s = st.session.source().clone();
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    let out = first_heard(&mut st, &ring, 0.1, 2048);
    assert!(out.iter().any(|x| x.abs() > 0.05), "input-monitored: the input is heard");
    assert!(out.iter().all(|x| x.abs() < 0.2), "fresh input only: the unmonitored 0.5 was dropped, not queued");
    assert!(shared.meters.lock().unwrap().tracks.get(&t).is_some_and(|m| m.peak[0] > 0.05), "and metered");
}

/// With Options > Monitor Input on Record-Enabled Tracks on, a stopped engine keeps rendering for
/// an armed track alone, so its input is heard and metered without the input-monitor switch.
#[test]
fn the_armed_input_option_keeps_a_stopped_armed_track_heard() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.record_arm = true;
    s.track_mut(t).unwrap().mixer.input = soundcraft_model::Route::Hardware("In 1".into());
    s.edit.set_flag(soundcraft_mix::MONITOR_ARMED_INPUT, true);
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, channel().0);
    let ring = record::InputRing::new(1, 48_000);
    tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
    let out = first_heard(&mut st, &ring, 0.5, 2048);
    assert!(!shared.playing.load(Ordering::Relaxed));
    assert!(out.iter().any(|x| x.abs() > 0.1), "armed, option on: the input is heard");
    assert!(shared.meters.lock().unwrap().tracks.get(&t).is_some_and(|m| m.peak[0] > 0.1), "and metered");
}

/// An aux on a hardware input keeps a stopped engine rendering, so its input is heard and metered without a monitor or
/// record button (#1960).
#[test]
fn a_stopped_aux_on_a_hardware_input_is_heard() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let (mut st, tx, ring, mut s, _) = monitor_session(48_000, 48_000);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = soundcraft_model::Route::Hardware("In 1".into());
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    let out = first_heard(&mut st, &ring, 0.5, 512);
    assert!(out.iter().any(|x| x.abs() > 0.1), "the input is heard");
    assert!(st.shared.meters.lock().unwrap().tracks.get(&aux).is_some_and(|m| m.peak[0] > 0.1), "and metered");
}

/// Turning input monitoring off while stopped drops the frames already rendered: a callback longer
/// than one render block leaves some pending, and monitoring that starts again must not replay them.
#[test]
fn monitoring_turned_off_while_stopped_does_not_replay_rendered_input() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    s.track_mut(t).unwrap().mixer.input = soundcraft_model::Route::Hardware("In 1".into());
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, channel().0);
    let ring = record::InputRing::new(1, 48_000);
    tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
    let mut out = first_heard(&mut st, &ring, 0.5, 768);
    assert!(out.iter().any(|x| x.abs() > 0.3), "monitored: the input is heard");
    let mut off = st.session.source().clone();
    off.track_mut(t).unwrap().mixer.input_monitor = false;
    tx.send(Cmd::Session(Arc::new(off.clone()), Vec::new(), None)).unwrap();
    st.fill(&mut out, 2);
    assert!(out.iter().all(|x| x.abs() < 1e-6), "unmonitored: silence");
    off.track_mut(t).unwrap().mixer.input_monitor = true;
    tx.send(Cmd::Session(Arc::new(off), Vec::new(), None)).unwrap();
    let out = first_heard(&mut st, &ring, 0.1, 768);
    assert!(out.iter().any(|x| x.abs() > 0.05), "monitored again: the input is heard");
    assert!(out.iter().all(|x| x.abs() < 0.2), "and only the fresh input, not the 0.5 rendered before");
}

/// Input the device queued while nothing read it is dropped when monitoring turns on: only the
/// newest is heard, not the older input in front of it.
#[test]
fn monitoring_turned_on_while_stopped_starts_with_the_newest_input() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.input = soundcraft_model::Route::Hardware("In 1".into());
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, channel().0);
    let ring = record::InputRing::new(1, 48_000);
    tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
    let mut out = vec![0.0f32; 2048 * 2];
    st.fill(&mut out, 2);
    assert!(out.iter().all(|x| x.abs() < 1e-6), "unmonitored: silence");
    // The device goes on queuing input after that callback: older input, then the newest.
    ring.push(&[0.5; 8192]);
    ring.push(&[0.1; 2048]);
    let mut on = st.session.source().clone();
    on.track_mut(t).unwrap().mixer.input_monitor = true;
    tx.send(Cmd::Session(Arc::new(on), Vec::new(), None)).unwrap();
    let out = first_heard(&mut st, &ring, 0.1, 2048);
    assert!(out.iter().any(|x| x.abs() > 0.05), "monitored: the input is heard");
    assert!(out.iter().all(|x| x.abs() < 0.2), "only the newest input, not the 0.5 queued before it");
}

/// A stopped engine at `session_rate` on a `device_rate` device, with one mono track on In 1 (not
/// monitored yet), and the input ring it reads from at `device_rate`.
fn monitor_session(session_rate: u32, device_rate: u32) -> (AudioState, Sender<Cmd>, Arc<record::InputRing>, soundcraft_model::Session, TrackId) {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let mut s = soundcraft_model::Session::new("t", soundcraft_time::SampleRate::new(session_rate).unwrap());
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.input = soundcraft_model::Route::Hardware("In 1".into());
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let st = AudioState::new(rx, shared, Arc::new(s.clone()), f64::from(device_rate), channel().0);
    let ring = record::InputRing::new(1, device_rate);
    tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
    (st, tx, ring, s, t)
}

/// The input runs first in each device cycle (it opened before the output on the device) while a
/// loop plays: a callback at the loop's wrap renders a short block and then the rest, and the
/// monitor still reads what the whole callback needs. No gap at any wrap, at a few buffer sizes
/// and with the session at another rate than the device (the mix resamples).
#[test]
fn monitoring_an_input_that_runs_first_has_no_gap_at_the_loop_wraps() {
    for (session_rate, device_rate) in [(48_000, 48_000), (44_100, 48_000)] {
        for n in [64usize, 256, 512, 1024] {
            let (mut st, tx, ring, mut s, t) = monitor_session(session_rate, device_rate);
            s.track_mut(t).unwrap().mixer.input_monitor = true;
            tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
            // A loop that is not a whole number of callbacks, so the wraps fall inside them.
            tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 1_000)) }).unwrap();
            let mut out = vec![0.0f32; n * 2];
            let seconds = 3 * device_rate as usize;
            let mut started = None;
            for k in 0..seconds / n {
                ring.delivery(n);
                ring.push(&vec![0.5; n]);
                st.fill(&mut out, 2);
                if started.is_none() && out.iter().any(|x| x.abs() > 0.1) {
                    started = Some((k, ring.underruns()));
                }
            }
            let (at, before) = started.unwrap_or_else(|| panic!("{session_rate}/{device_rate} Hz, {n}: the input is never heard"));
            assert!(at < 8, "{session_rate}/{device_rate} Hz, {n}: heard only from callback {at}");
            assert_eq!(ring.underruns(), before, "{session_rate}/{device_rate} Hz, {n}: the monitor ran dry at a loop wrap");
        }
    }
}

/// Loop Record with the input left to the interface: every round, also across the callback in which the loop goes round,
/// plays the session exactly as with a silent singer, and neither the input nor the take that is being replaced.
#[test]
fn loop_record_leaves_the_input_to_the_interface_in_every_round() {
    use soundcraft_model::{Clip, SourceAudio, SourceId, TrackKind};
    let play = |direct: bool, sung: f32| {
        let (mut st, tx, ring, mut s, armed) = monitor_session(48_000, 48_000);
        tx.send(Cmd::Input(Arc::clone(&ring), direct)).unwrap();
        for (source, level) in [(SourceId(5), 0.1), (SourceId(6), 0.9)] {
            let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 48_000]] };
            s.pool.insert(source, Arc::new(SourceAudio::new(audio)));
        }
        let backing = s.add_track(TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        for (track, source) in [(backing, SourceId(5)), (armed, SourceId(6))] {
            let clip = Clip::audio(s.new_clip_id(), "clip", source, 0, 0, 48_000);
            s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
        }
        s.edit.click = false;
        s.track_mut(armed).unwrap().mixer.record_arm = true;
        s.edit.set_flag(soundcraft_mix::MONITOR_ARMED_INPUT, true);
        s.edit.set_flag("options.low_latency_monitoring", true);
        tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        // The loop is a little under three callbacks long, so it goes round inside one.
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 1400)) }).unwrap();
        let mut heard = Vec::new();
        for _ in 0..12 {
            ring.push(&[sung; 512]);
            let mut out = vec![0.0f32; 512 * 2];
            st.fill(&mut out, 2);
            heard.extend(out);
        }
        assert!(st.shared.position.load(Ordering::Relaxed) < 1400, "the loop went round");
        heard
    };
    let session = play(false, 0.0);
    assert!(session.iter().any(|x| *x > 0.01) && session.iter().all(|x| *x < 0.2), "the backing is heard, the old take isn't");
    assert_ne!(play(false, 0.5), session, "an input from another device is played here");
    assert_eq!(play(true, 0.5), session);
}

/// With Low Latency Monitoring on, an input the interface plays itself isn't heard from here as well, also after the
/// session changes its rate, and still shows on the meter. An input from another device is played as before.
#[test]
fn low_latency_monitoring_leaves_only_the_interfaces_own_input_to_it() {
    for direct in [false, true] {
        let (mut st, tx, ring, mut s, t) = monitor_session(48_000, 48_000);
        tx.send(Cmd::Input(Arc::clone(&ring), direct)).unwrap();
        s.track_mut(t).unwrap().mixer.input_monitor = true;
        s.edit.set_flag("options.low_latency_monitoring", true);
        for rate in [48_000, 96_000] {
            s.sample_rate = soundcraft_time::SampleRate::new(rate).unwrap();
            tx.send(Cmd::Session(Arc::new(s.clone()), Vec::new(), None)).unwrap();
            let mut out = vec![0.0f32; 512 * 2];
            for _ in 0..4 {
                ring.push(&[0.5; 512]);
                st.fill(&mut out, 2);
            }
            assert_eq!(out.iter().all(|x| *x == 0.0), direct, "by the interface: {direct}, session at {rate}");
            let peak = st.shared.meters.lock().unwrap().tracks.get(&t).map(|m| m.peak[0]);
            assert!(peak.is_some_and(|p| p > 0.4), "the meter shows the input: {peak:?}");
        }
    }
}

/// A session at another rate, sent the way the program sends it, starts a new mix engine: it leaves the input to the
/// interface as the old one did, until the output has moved to another device.
#[test]
fn low_latency_monitoring_lasts_through_another_sample_rate_and_ends_with_the_interface() {
    let (mut st, tx, ring, mut s, t) = monitor_session(48_000, 48_000);
    let mut side = Side::new(48_000.0, channel().1);
    tx.send(Cmd::Input(Arc::clone(&ring), true)).unwrap();
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    s.edit.set_flag("options.low_latency_monitoring", true);
    let silent = |st: &mut AudioState| {
        let mut out = vec![0.0f32; 512 * 2];
        for _ in 0..4 {
            ring.push(&[0.5; 512]);
            st.fill(&mut out, 2);
        }
        out.iter().all(|x| *x == 0.0)
    };
    for rate in [48_000, 96_000, 48_000] {
        s.sample_rate = soundcraft_time::SampleRate::new(rate).unwrap();
        publish(&mut side, &tx, s.clone());
        assert!(silent(&mut st), "session at {rate}");
    }
    stream::note_reroute(&st.shared, &cpal::Error::new(cpal::ErrorKind::Xrun));
    assert!(silent(&mut st), "a dropout moves nothing");
    stream::note_reroute(&st.shared, &cpal::Error::new(cpal::ErrorKind::DeviceChanged));
    assert!(!silent(&mut st), "the new output isn't the input's interface");
}

/// The output's channel names are those of the device it opened on: once the stream has moved to
/// a new default output, none are given.
#[test]
fn a_moved_output_gives_no_channel_names() {
    let mut player = Player::lost_for_tests(Arc::new(Session::default()), "UFX", false);
    player.channel_names = vec!["Analog 1".into()];
    stream::note_reroute(&player.shared, &cpal::Error::new(cpal::ErrorKind::Xrun));
    assert_eq!(player.device_channel_names(), ["Analog 1"], "a dropout moves nothing");
    stream::note_reroute(&player.shared, &cpal::Error::new(cpal::ErrorKind::DeviceChanged));
    assert!(player.device_channel_names().is_empty());
}

/// Muting the software copy of an input takes nothing from the mix's delay, though the muted track is the slowest one:
/// a take lands where it does with Low Latency Monitoring off. So it does in a punch, in a loop, and when the option is
/// switched or the output moves to another device during the take.
#[test]
fn low_latency_monitoring_does_not_move_a_take() {
    use std::time::{Duration, Instant};
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum During {
        Nothing,
        Switched,
        OutputMoved,
    }
    let t0 = Instant::now();
    let lands = |on: bool, punch: Option<Range>, looped: Option<Range>, during: During| {
        let (mut st, tx, ring, mut s, t) = monitor_session(48_000, 48_000);
        s.edit.delay_compensation = true;
        s.edit.set_flag("options.low_latency_monitoring", on);
        maximizers(&mut s, t, 2);
        let mixer = &mut s.track_mut(t).unwrap().mixer;
        (mixer.record_arm, mixer.input_monitor) = (true, true);
        tx.send(Cmd::Input(Arc::clone(&ring), true)).unwrap();
        tx.send(Cmd::Session(Arc::new(s.clone()), Vec::new(), None)).unwrap();
        st.shared.output_latency.observe(Some(Duration::from_micros(6_750)), 480, 48_000);
        let mut quiet = true;
        let callback = |st: &mut AudioState, k: u32, clock: bool| {
            ring.push(&[0.5; 256]);
            st.callback_at = Some(t0 + Duration::from_micros(u64::from(k) * 16_000 / 3));
            st.playback_clock = clock.then(|| 100.0 + f64::from(k) * 256.0 / 48_000.0);
            let mut out = [0.0f32; 512];
            st.fill(&mut out, 2);
            out.iter().all(|x| *x == 0.0)
        };
        // The input is heard for a while before the pass, as it is when a track is armed.
        (0..10).for_each(|k| quiet &= callback(&mut st, k, true));
        st.shared.heard.begin_record();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        tx.send(Cmd::Punch(punch, false)).unwrap();
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped }).unwrap();
        (10..30).for_each(|k| quiet &= callback(&mut st, k, true));
        match during {
            During::Nothing => {}
            During::Switched => {
                s.edit.set_flag("options.low_latency_monitoring", !on);
                tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
            }
            During::OutputMoved => stream::note_reroute(&st.shared, &cpal::Error::new(cpal::ErrorKind::DeviceChanged)),
        }
        // A moved output no longer tells the stream clock's time (see `latency::clock_still_usable`).
        let quiet_after = (30..70).filter(|k| !callback(&mut st, *k, during != During::OutputMoved)).count() == 0;
        let captured = latency::Moment { at: t0 + Duration::from_millis(50), clock: Some(100.05) };
        let start = punch.map_or(0, |p| p.start);
        let heard = &st.shared.heard;
        let round = looped.map(|l| l.len() as f64);
        let (at, _) = heard.take_start_heard(start as f64, 48_000.0, round, Some(captured), None).unwrap();
        let offset = latency::placement_offset(at, captured, 48_000.0, Some(Duration::from_millis(14)));
        let kept = heard.punch_compensation(start as f64, 48_000.0);
        let compensation = heard.take_start_compensation(start as f64, 48_000.0);
        assert_eq!(compensation, 2 * MAXIMIZER, "on: {on}, punch {punch:?}, loop {looped:?}, {during:?}");
        ((quiet, quiet_after), (offset, compensation, kept, st.shared.position.load(Ordering::Relaxed)))
    };
    let (punch, looped) = (Range::new(2_000, 9_000), Range::new(0, 4_800));
    for (punch, looped) in [(None, None), (Some(punch), None), (None, Some(looped))] {
        for during in [During::Nothing, During::Switched, During::OutputMoved] {
            let (off, on) = (lands(false, punch, looped, during), lands(true, punch, looped, during));
            let at = format!("punch {punch:?}, loop {looped:?}, {during:?}");
            assert_eq!(off.0, (false, during == During::Switched), "off, {at}: who plays the input");
            assert_eq!(on.0, (true, during == During::Nothing), "on, {at}: who plays the input");
            assert_eq!(on.1, off.1, "{at}: the take moved");
        }
    }
}

/// In a session at twice the device rate, monitoring that starts again starts on enough of the
/// newest input: the callback's device frames are counted in session frames, so the input lasts
/// to the end of the callback instead of running out halfway.
#[test]
fn monitoring_turned_on_in_a_mixed_rate_session_keeps_a_whole_callback_of_input() {
    let (mut st, tx, ring, mut s, t) = monitor_session(96_000, 48_000);
    let mut out = vec![0.0f32; 512 * 2];
    st.fill(&mut out, 2);
    ring.push(&[0.5; 4096]);
    ring.push(&[0.1; 1024]);
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    let out = first_heard(&mut st, &ring, 0.1, 512);
    let left: Vec<f32> = out.iter().step_by(2).copied().collect();
    assert!(left.iter().all(|x| *x < 0.2), "only the newest input, not the 0.5 queued before it");
    // The last frame or two read past the newest input: interpolation needs the frame after it.
    assert!(left[256..508].iter().all(|x| *x > 0.05), "the input lasts the whole callback: {:?}", left.iter().position(|x| *x <= 0.05));
}

/// The filter that converts to the device's rate reads ahead of what is played. Monitoring that starts keeps input for
/// that too, or it would be missing at the start of the next callback.
#[test]
fn monitoring_turned_on_in_a_mixed_rate_session_goes_on_into_the_next_callback() {
    let (mut st, tx, ring, mut s, t) = monitor_session(96_000, 48_000);
    let mut out = vec![0.0f32; 512 * 2];
    st.fill(&mut out, 2);
    ring.push(&[0.5; 512]);
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    first_heard(&mut st, &ring, 0.1, 512);
    for callback in 2..10 {
        ring.push(&[0.1; 512]);
        st.fill(&mut out, 2);
        let missing = out.iter().step_by(2).filter(|x| **x < 0.04).count();
        assert_eq!(missing, 0, "frames of callback {callback} are without input");
    }
}

/// A device callback longer than the output's scratch buffer (8192 frames) is filled in parts, with
/// no input arriving between them: monitoring starts once there is enough for all of them, not for
/// the first, and does not run dry in the last.
#[test]
fn monitoring_lasts_through_a_device_callback_filled_in_parts() {
    let (mut st, tx, ring, mut s, t) = monitor_session(48_000, 48_000);
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    let mut out = vec![0.0f32; 2 * 3 * 8192];
    for _ in 0..6 {
        (0..3 * 8192 / 512).for_each(|_| ring.push(&[0.5; 512]));
        out.chunks_mut(2 * 8192).for_each(|part| st.fill_part(part, 2, 3 * 8192));
    }
    assert!(out.iter().all(|x| x.abs() > 0.1), "the input is heard to the end of the callback");
    assert_eq!(ring.underruns(), 0);
}

/// Stale input is dropped before the first read, whatever the input callback is doing: the monitor
/// reads silence, not the stale frames; once enough new input is there only that is heard.
#[test]
fn monitor_input_is_silent_until_stale_input_is_trimmed() {
    let (mut st, tx, ring, mut s, t) = monitor_session(48_000, 48_000);
    let mut out = vec![0.0f32; 512 * 2];
    st.fill(&mut out, 2);
    ring.push(&[0.5; 4096]);
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    st.fill(&mut out, 2);
    assert!(out.iter().all(|x| x.abs() < 1e-6), "no new input yet: silence, not the stale input");
    let out = first_heard(&mut st, &ring, 0.1, 512);
    assert!(out.iter().any(|x| x.abs() > 0.05), "trimmed: the input is heard");
    assert!(out.iter().all(|x| x.abs() < 0.2), "and only the newest, not the stale 0.5");
}

/// With delay compensation holding an armed track's input back (lookahead on another track),
/// turning Options > Monitor Input on Record-Enabled Tracks off and on again while stopped does not
/// replay the input it heard before: the delay lines are dropped when rendering pauses.
#[test]
fn the_armed_input_option_turned_on_again_does_not_replay_delayed_input() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let (mut st, tx, ring, mut s, t) = monitor_session(48_000, 48_000);
    s.track_mut(t).unwrap().mixer.record_arm = true;
    let latent = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 10.0);
    s.track_mut(latent).unwrap().mixer.inserts[0] = Some(comp);
    s.edit.set_flag(soundcraft_mix::MONITOR_ARMED_INPUT, true);
    tx.send(Cmd::Session(Arc::new(s.clone()), Vec::new(), None)).unwrap();
    let mut out = vec![0.0f32; 512 * 2];
    for _ in 0..4 {
        ring.push(&[0.5; 512]);
        st.fill(&mut out, 2);
    }
    assert!(out.iter().any(|x| x.abs() > 0.3), "on: the input is heard");
    s.edit.set_flag(soundcraft_mix::MONITOR_ARMED_INPUT, false);
    tx.send(Cmd::Session(Arc::new(s.clone()), Vec::new(), None)).unwrap();
    for _ in 0..4 {
        ring.push(&[0.0; 512]);
        st.fill(&mut out, 2);
        assert!(out.iter().all(|x| x.abs() < 1e-6), "off: silence");
    }
    s.edit.set_flag(soundcraft_mix::MONITOR_ARMED_INPUT, true);
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    for _ in 0..3 {
        ring.push(&[0.0; 512]);
        st.fill(&mut out, 2);
        assert!(out.iter().all(|x| x.abs() < 1e-6), "on again with a silent input: none of the old 0.5 replayed");
    }
}

/// With 64-frame callbacks a read leaves about 150 frames of input in the ring. When nothing
/// listens any more they are dropped: one new input block during the pause does not bring them
/// back as the first thing heard later.
#[test]
fn monitoring_that_resumes_does_not_replay_the_input_from_before_the_pause() {
    let (mut st, tx, ring, mut s, t) = monitor_session(48_000, 48_000);
    let mut monitor = |on: bool| {
        s.track_mut(t).unwrap().mixer.input_monitor = on;
        tx.send(Cmd::Session(Arc::new(s.clone()), Vec::new(), None)).unwrap();
    };
    let mut out = vec![0.0f32; 2 * 64];
    monitor(true);
    for _ in 0..4 {
        ring.push(&[0.5; 64]);
    }
    st.fill(&mut out, 2);
    assert!(out.iter().any(|x| *x > 0.1), "the input is heard");
    monitor(false);
    st.fill(&mut out, 2);
    assert!(out.iter().all(|x| *x == 0.0), "nothing listens");
    // One block of input with the other sign arrives during the pause, then monitoring resumes.
    ring.push(&[-0.5; 64]);
    monitor(true);
    st.fill(&mut out, 2);
    assert!(out.iter().all(|x| *x < 0.1), "the input from before the pause is heard again");
    for _ in 0..4 {
        ring.push(&[-0.5; 64]);
        st.fill(&mut out, 2);
    }
    assert!(out.iter().all(|x| *x < 0.1) && out.iter().any(|x| *x < -0.1), "the new input is heard");
}

/// A stopped engine with one record-enabled instrument track and a MIDI feed with one open port.
fn keyboard_session() -> (AudioState, Sender<Cmd>, Arc<midi::MidiFeed>, soundcraft_model::Session, TrackId) {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let tr = s.track_mut(t).unwrap();
    tr.instrument = Some(Insert::new("subtractive_synth"));
    tr.mixer.record_arm = true;
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let st = AudioState::new(rx, shared, Arc::new(s.clone()), 48_000.0, channel().0);
    let feed = Arc::new(midi::MidiFeed::default());
    feed.set_connected(1);
    tx.send(Cmd::Midi(Arc::clone(&feed))).unwrap();
    (st, tx, feed, s, t)
}

/// The punch range the player sends reaches the mix: an armed track plays its clip before and
/// after it and hears its input inside it. The pass that follows, with no range, hears the input
/// throughout.
#[test]
fn a_punch_reaches_the_mix_and_ends_with_its_pass() {
    use soundcraft_model::{ChannelFormat, Clip, Route, SourceAudio, SourceId, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(6), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 48_000]] })));
    let id = s.new_clip_id();
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::audio(id, "x", SourceId(6), 0, 0, 48_000));
    track.mixer.record_arm = true;
    track.mixer.input = Route::Hardware("In 1".into());
    // Armed tracks hear their input while recording only with the option on (#42).
    s.edit.set_flag(soundcraft_mix::MONITOR_ARMED_INPUT, true);
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, channel().0);
    let ring = record::InputRing::new(1, 48_000);
    tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
    let (clip, input) = (0.2 * std::f32::consts::FRAC_1_SQRT_2, 0.6 * std::f32::consts::FRAC_1_SQRT_2);
    let mut out = vec![0.0f32; 2 * 2048];
    // As the app starts a punch: the pass, its range, then the transport.
    let punch = Range::new(700, 1300);
    tx.send(Cmd::Recording(true, 1)).unwrap();
    tx.send(Cmd::Punch(Some(punch), false)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    // Fewer than three blocks are not enough to start reading from.
    for _ in 0..3 {
        ring.push(&[0.6; 4096]);
    }
    st.fill(&mut out, 2);
    for (at, x) in out.iter().step_by(2).enumerate() {
        let want = if punch.contains(at as i64) { input } else { clip };
        assert!((x - want).abs() < 1e-3, "punched pass, sample {at}: {x}, want {want}");
    }
    // The pass ends; the next has no range and hears the input from its first sample.
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Recording(false, 1)).unwrap();
    tx.send(Cmd::Recording(true, 2)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    ring.push(&[0.6; 4096]);
    st.fill(&mut out, 2);
    for (at, x) in out.iter().step_by(2).enumerate() {
        assert!((x - input).abs() < 1e-3, "pass with no range, sample {at}: {x}, want {input}");
    }
}

/// Runs `callbacks` device callbacks of 1024 frames; whether the last one has sound in it.
fn heard(st: &mut AudioState, callbacks: usize) -> bool {
    let mut out = vec![0.0f32; 2048];
    (0..callbacks).for_each(|_| st.fill(&mut out, 2));
    out.iter().any(|x| x.abs() > 0.003)
}

#[test]
fn the_midi_keyboard_window_plays_a_stopped_instrument_with_no_device_connected() {
    // Issue #1752: a user without a hardware keyboard plays through the MIDI Keyboard window.
    let (mut st, _tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    feed.set_connected(0);
    feed.receive(0, &[0x90, 60, 100]);
    assert!(!heard(&mut st, 4), "no device and no window: nothing plays live");
    feed.set_keyboard_open(true);
    feed.receive(0, &[0x90, 60, 100]);
    assert!(heard(&mut st, 4), "stopped, the window's key plays the record-enabled instrument");
    feed.receive(0, &[0x80, 60, 0]);
    assert!(!heard(&mut st, 60), "and ends with its release");
    // The window closes with a key held: the note does not sound again when it reopens.
    feed.receive(0, &[0x90, 62, 100]);
    assert!(heard(&mut st, 4));
    feed.set_keyboard_open(false);
    heard(&mut st, 4);
    feed.receive(0, &[0x90, 64, 100]);
    assert!(!heard(&mut st, 4), "closed and no device: nothing comes in live");
    feed.set_keyboard_open(true);
    assert!(!heard(&mut st, 60), "the key held at the close is let go, and the later one was not kept");
}

/// Closing the MIDI Keyboard window lets go of what it holds also while a device is connected,
/// when live MIDI stays on: a note sent through the window's port (a key, or
/// `midi.keyboard_send`) does not keep sounding after the close.
#[test]
fn closing_the_midi_keyboard_window_lets_go_of_its_notes_with_a_device_connected() {
    let (mut st, _tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    feed.set_keyboard_open(true);
    let port = feed.ports().assign(midi::KEYBOARD_PORT);
    feed.receive(port, &[0x90, 60, 100]);
    assert!(heard(&mut st, 4), "a device is connected and the window plays");
    feed.set_keyboard_open(false);
    assert!(!heard(&mut st, 200), "the window is closed: its note does not keep sounding");
    feed.set_keyboard_open(false);
    feed.receive(0, &[0x90, 62, 100]);
    assert!(heard(&mut st, 4), "the device still plays");
}

/// While recording with no device connected, the window's notes are heard and written down.
#[test]
fn the_midi_keyboard_window_is_heard_while_recording_with_no_device_connected() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    feed.set_connected(0);
    feed.set_keyboard_open(true);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    heard(&mut st, 1);
    feed.receive(0, &[0x90, 60, 100]);
    assert!(heard(&mut st, 4), "the armed instrument plays the window's key during the pass");
    feed.receive(0, &[0x80, 60, 0]);
    heard(&mut st, 1);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0x90, 60), (0x80, 60)]);
}

#[test]
fn a_midi_keyboard_plays_and_records_through_a_record_enabled_instrument() {
    let (mut st, tx, feed, mut s, t) = keyboard_session();
    // The feed's clock stands still: an event's place does not depend on how fast the test runs.
    feed.set_clock(1);
    // Not record-enabled: the engine stays idle and the key press is not kept for later.
    s.track_mut(t).unwrap().mixer.record_arm = false;
    tx.send(Cmd::Session(Arc::new(s.clone()), Vec::new(), None)).unwrap();
    feed.receive(0, &[0x90, 60, 100]);
    assert!(!heard(&mut st, 4));
    s.track_mut(t).unwrap().mixer.record_arm = true;
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    assert!(!heard(&mut st, 4), "the earlier key press is gone");
    feed.receive(0, &[0x90, 60, 100]);
    assert!(heard(&mut st, 4), "stopped, a record-enabled instrument plays the keyboard");
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert!(rec.is_empty(), "nothing is recorded while stopped");
    // Recording: the events come back with the position they were played at.
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The callback takes each in a microsecond after it arrived.
    feed.set_clock(2);
    feed.receive(0, &[0x90, 64, 90]);
    feed.set_clock(3);
    st.fill(&mut out, 2);
    feed.set_clock(4);
    feed.receive(0, &[0x80, 64, 0]);
    feed.set_clock(5);
    st.fill(&mut out, 2);
    st.fill(&mut out, 2);
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0x90, 64), (0x80, 64)]);
    assert_eq!((rec[0].arrived, rec[1].arrived), (2, 4), "when each arrived, not when it was written down");
    // One callback is 1024 frames; each event arrived as its callback started, when the player
    // had heard the frame before it.
    assert_eq!((rec[0].at, rec[1].at), (48_000 + 1023, 48_000 + 2047));
    assert_eq!(feed.take_recorded_lost(), 0);
}

/// Port 0 sends controllers for some callbacks, each time as many as the queue from the devices
/// holds, and leaves room there for two more: the callback that takes them in has more waiting
/// than it can hold, though the queue from the devices dropped nothing. The feed's clock stands
/// still, so that how much is waiting does not depend on how fast the test runs.
fn fill_waiting_midi(st: &mut AudioState, feed: &midi::MidiFeed) -> usize {
    feed.set_clock(1);
    let mut sent = 0;
    let mut send = |n: usize| {
        (0..n).for_each(|_| feed.receive(0, &[0xB0, 1, 0]));
        sent += n;
    };
    for _ in 0..callback::MIDI_WAITING / midi::INCOMING {
        send(midi::INCOMING);
        heard(st, 1);
    }
    send(midi::INCOMING - 2);
    sent
}

/// A burst that arrives at once and is more than one block hands the engine is played whole, in
/// order, a block's worth at a time: the key that is down goes on sounding through it, and ends
/// with its own release (#2066).
#[test]
fn a_dense_midi_burst_is_played_whole_without_cutting_the_held_note() {
    let (mut st, _tx, feed, ..) = keyboard_session();
    feed.receive(0, &[0x90, 64, 100]);
    assert!(heard(&mut st, 4));
    let burst = midi::INCOMING - 1;
    for n in 0..burst {
        feed.receive(0, &[0xB0, 20 + (n >> 7) as u8, (n & 0x7F) as u8]);
    }
    // Blocks of 128 frames, one a callback, to see all that the engine is handed.
    let mut out = vec![0.0f32; 256];
    let mut handed = Vec::new();
    for _ in 0..100 {
        st.fill(&mut out, 2);
        assert!(st.mix.midi.len() <= callback::MIDI_EVENTS, "no more than the instruments' queues hold");
        assert_eq!(st.mix.midi_lost, 0, "nothing was lost");
        handed.extend(st.mix.midi.iter().map(|e| usize::from(e.data1 - 20) << 7 | usize::from(e.data2)));
    }
    assert!(handed.iter().copied().eq(0..burst), "every event, once and in order");
    assert!(heard(&mut st, 4), "the key is still down");
    feed.receive(0, &[0x80, 64, 0]);
    assert!(!heard(&mut st, 60));
}

#[test]
fn an_audition_plays_on_a_stopped_track_that_is_not_armed_and_its_release_lets_the_engine_rest() {
    use soundcraft_mix::{Audition, AuditionEvent};
    let (mut st, tx, _feed, mut s, t) = keyboard_session();
    s.track_mut(t).unwrap().mixer.record_arm = false;
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    assert!(!heard(&mut st, 4), "nothing plays and nothing is monitored");
    assert!(st.shared.audition.push(Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } }));
    assert!(heard(&mut st, 4), "the auditioned note sounds while stopped");
    assert!(heard(&mut st, 40), "and is held until its release");
    assert!(st.shared.audition.push(Audition { track: t, event: AuditionEvent::Off { note: 60 } }));
    // Past the tail and the quiet run after it (a callback is 1024 frames at 48 kHz) the engine
    // goes idle again.
    let tail = ((soundcraft_mix::AUDITION_TAIL_SECS + soundcraft_mix::AUDITION_QUIET_SECS) * 48_000.0 / 1024.0) as usize + 2;
    assert!(!heard(&mut st, tail), "the release ended the note");
    assert!(!st.mix.auditioning());
    // A dropped audition (here: a full queue) releases what is held.
    assert!(st.shared.audition.push(Audition { track: t, event: AuditionEvent::On { note: 64, velocity: 100 } }));
    assert!(heard(&mut st, 2));
    while st.shared.audition.push(Audition { track: t, event: AuditionEvent::Off { note: 1 } }) {}
    assert!(!heard(&mut st, tail), "a loss left the note held");
}

/// A Stop or Locate cancels the auditions sent before it, also when both reach the audio thread
/// in the same callback (the auditions are taken before the commands), and keeps those sent after.
#[test]
fn a_stop_or_locate_cancels_the_auditions_sent_before_it_only() {
    use soundcraft_mix::{Audition, AuditionEvent};
    for locate in [false, true] {
        let (mut st, tx, _feed, mut s, t) = keyboard_session();
        s.track_mut(t).unwrap().mixer.record_arm = false;
        tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
        assert!(!heard(&mut st, 4));
        let on = |note| Audition { track: t, event: AuditionEvent::On { note, velocity: 100 } };
        // As `Player::stop` and `Player::locate` send it: the cut, then the command.
        let reset = |st: &AudioState| {
            tx.send(Cmd::CutAuditions(st.shared.audition.cut())).unwrap();
            tx.send(if locate { Cmd::Locate(0) } else { Cmd::Stop }).unwrap();
        };
        assert!(st.shared.audition.push(on(60)));
        reset(&st);
        assert!(!heard(&mut st, 4), "locate {locate}: the key sent before is not heard after");
        assert!(!st.mix.auditioning(), "locate {locate}: and holds nothing");
        assert!(st.shared.audition.push(on(62)));
        reset(&st);
        assert!(st.shared.audition.push(on(64)));
        assert!(heard(&mut st, 4), "locate {locate}: the key sent after sounds");
    }
}

#[test]
fn sysex_played_while_recording_is_in_the_take_at_its_position_and_is_not_played() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    let xg_on = [0xF0, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7];
    feed.begin_pass();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    // Callbacks of 128 frames, each rendering at most one block: what the engine is handed,
    // block by block, are the notes and not the SysEx placeholder.
    let mut out = vec![0.0f32; 256];
    let mut handed: Vec<u8> = Vec::new();
    let mut run = |st: &mut AudioState, callbacks: usize| {
        for _ in 0..callbacks {
            st.fill(&mut out, 2);
            handed.extend(st.mix.midi.iter().map(|e| e.status));
        }
    };
    run(&mut st, 8);
    feed.receive(0, &xg_on);
    feed.receive(0, &[0x90, 64, 90]);
    run(&mut st, 8);
    feed.receive(0, &[0x80, 64, 0]);
    run(&mut st, 8);
    let (mut rec, mut sysex) = (Vec::new(), midi::RecordedSysex::default());
    feed.take_recorded_sysex(&mut rec, &mut sysex);
    // At the position it was played at, the note's: the frame before the playhead of the
    // callback that read them.
    let at = 48_000 + 8 * 128 - 1;
    assert_eq!(rec.iter().map(|e| (e.status, e.data1, e.at)).collect::<Vec<_>>(), [(0xF0, 0, at), (0x90, 64, at), (0x80, 64, at + 8 * 128)]);
    assert_eq!(sysex.messages, [xg_on.to_vec()]);
    handed.dedup();
    assert_eq!(handed, [0x90, 0x80], "only the notes reach the instrument");
    assert_eq!((feed.take_recorded_lost(), feed.take_sysex_dropped()), (0, 0));
}

/// Microseconds the playhead takes for `frames` at 48 kHz, as the feed's clock counts them
/// (rounded up: an age is rounded down to whole frames).
fn micros(frames: i64) -> i64 {
    (frames * 1_000_000 + 47_999) / 48_000
}

#[test]
fn a_long_sysex_is_in_the_take_where_it_began_not_where_it_ended() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    feed.begin_pass();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The dump begins as the playhead is at 1024 and takes four callbacks to arrive (over a
    // 5-pin cable a 4 KiB dump takes about 1.3 s); a note comes with its last piece, read as it
    // came, at the frame before the playhead.
    feed.receive(0, &[0xF0, 0x41, 0x10]);
    feed.set_clock(1 + micros(4096));
    (0..4).for_each(|_| st.fill(&mut out, 2));
    feed.receive(0, &[0x42, 0x12, 0x00, 0xF7]);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let (mut rec, mut sysex) = (Vec::new(), midi::RecordedSysex::default());
    feed.take_recorded_sysex(&mut rec, &mut sysex);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0xF0, 1024), (0x90, 1024 + 4096 - 1)]);
    assert_eq!(sysex.messages, [vec![0xF0, 0x41, 0x10, 0x42, 0x12, 0x00, 0xF7]]);
}

#[test]
fn a_sysex_begun_before_the_loop_went_round_is_in_the_round_it_began_in() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    feed.begin_pass();
    // The loop is four callbacks long. A pre-roll of one callback leads into it.
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(1024, 5120)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    st.fill(&mut out, 2);
    // Begun at 2048 in the first round, ended a whole round later, at 2048 in the second (the
    // note that comes with it: read as it came, at the frame before the playhead).
    feed.receive(0, &[0xF0, 0x7E, 0x7F]);
    feed.set_clock(1 + micros(4096));
    (0..4).for_each(|_| st.fill(&mut out, 2));
    feed.receive(0, &[0x09, 0x01, 0xF7]);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let (mut rec, mut bytes) = (Vec::new(), midi::RecordedSysex::default());
    feed.take_recorded_sysex(&mut rec, &mut bytes);
    let sysex = rec.iter().find(|e| e.status == midi::RecordedMidi::SYSEX);
    let note = rec.iter().find(|e| e.status == 0x90);
    assert_eq!((sysex.map(|e| e.at), note.map(|e| e.at)), (Some(2048), Some(2047)), "{rec:?}");
    assert_eq!(rec.iter().filter(|e| e.is_wrap()).count(), 1, "{rec:?}");
    // In the pre-roll nothing went round: a message begun there stays before the loop.
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    feed.begin_pass();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(2048, 6144)) }).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0xF0, 0x7E, 0x7F]);
    feed.set_clock(1 + micros(2048));
    (0..2).for_each(|_| st.fill(&mut out, 2));
    feed.receive(0, &[0x09, 0x01, 0xF7]);
    st.fill(&mut out, 2);
    rec.clear();
    feed.take_recorded_sysex(&mut rec, &mut bytes);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0xF0, 1024)]);
}

/// A loop pass over 1024-frame callbacks with 480 frames of output latency: a note is played
/// near the end of the first round, a SysEx dump begins just after it and ends after the loop
/// went round, and the callback that reads the dump runs `late` frames late. Where the note and
/// the dump are in the take, and the marks of the rounds between them.
fn a_sysex_across_the_loop_read_by_a_late_callback(late: i64) -> (Option<Samples>, Option<Samples>, usize) {
    let (mut st, tx, feed) = latent_keyboard_session(480);
    feed.begin_pass();
    // The loop is four callbacks long. A pre-roll of one callback leads into it.
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(1024, 5120)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    (0..5).for_each(|_| st.fill(&mut out, 2));
    // The note goes down 424 frames before the callback that renders from 5120 (it goes round
    // to 1024 once that callback has read the queue).
    let note_at = 100_000;
    feed.set_clock(note_at);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(note_at + micros(424));
    st.fill(&mut out, 2);
    // The dump begins 100 frames later, and ends 800 frames after that: the player has heard
    // the loop go round by then.
    let began = note_at + micros(424) + micros(100);
    feed.set_clock(began);
    feed.receive(0, &[0xF0, 0x7E, 0x7F]);
    feed.set_clock(began + micros(800));
    feed.receive(0, &[0x09, 0x01, 0xF7]);
    feed.set_clock(began + micros(924 + late));
    st.fill(&mut out, 2);
    let (mut rec, mut bytes) = (Vec::new(), midi::RecordedSysex::default());
    feed.take_recorded_sysex(&mut rec, &mut bytes);
    assert_eq!(bytes.messages, [vec![0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7]]);
    let at = |status: u8| rec.iter().find(|e| e.status == status).map(|e| e.at);
    (at(0x90), at(midi::RecordedMidi::SYSEX), rec.iter().filter(|e| e.is_wrap()).count())
}

#[test]
fn a_long_sysex_across_the_loop_is_where_it_was_heard_in_its_round_and_not_before_what_came_before_it() {
    // The note was heard at 5120 - 424 - 480. The dump began 100 frames later, in the first
    // round: read 924 frames later from 2048 in the second round, that is 2048 - 924 - 480 a
    // round back.
    let (note, sysex, wraps) = a_sysex_across_the_loop_read_by_a_late_callback(0);
    assert_eq!((note, sysex, wraps), (Some(5120 - 424 - 480), Some(2048 - 924 - 480 + 4096), 1));
    // Read 1000 frames late, the dump seems that much older, which would put it before the
    // note played ahead of it: it goes where the note is, in the same round.
    let (note, sysex, wraps) = a_sysex_across_the_loop_read_by_a_late_callback(1000);
    assert_eq!((note, sysex, wraps), (Some(5120 - 424 - 480), note, 1));
}

/// A loop pass over 1024-frame callbacks with 480 frames of output latency, played from `from`
/// over the loop 1024..5120 (four callbacks): a SysEx dump begins 100 frames after the callback
/// that renders from 1024, and its last byte is read `callbacks` callbacks later. Where the dump
/// is in the take.
fn a_sysex_begun_as_the_callback_at_1024_ran(from: Samples, callbacks: usize) -> Option<Samples> {
    let (mut st, tx, feed) = latent_keyboard_session(480);
    feed.begin_pass();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from, end: None, looped: Some(Range::new(1024, 5120)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    for _ in 0..=(1024 - from) / 1024 {
        st.fill(&mut out, 2);
    }
    let began = 10_000;
    feed.set_clock(began);
    feed.receive(0, &[0xF0, 0x7E, 0x7F]);
    for n in 1..callbacks {
        feed.set_clock(began + micros(924 + 1024 * (n as i64 - 1)));
        st.fill(&mut out, 2);
    }
    feed.receive(0, &[0x09, 0x01, 0xF7]);
    feed.set_clock(began + micros(924 + 1024 * (callbacks as i64 - 1)));
    st.fill(&mut out, 2);
    let (mut rec, mut bytes) = (Vec::new(), midi::RecordedSysex::default());
    feed.take_recorded_sysex(&mut rec, &mut bytes);
    rec.iter().find(|e| e.status == midi::RecordedMidi::SYSEX).map(|e| e.at)
}

#[test]
fn a_sysex_begun_before_the_first_position_was_heard_is_there_also_when_it_ends_a_round_later() {
    // Played from the loop start: the dump began when the player had heard nothing yet (at
    // 2048 - 924 - 480), so it goes where the transport started, whether its last byte comes
    // in the same round or after the loop went round.
    assert_eq!([a_sysex_begun_as_the_callback_at_1024_ran(1024, 1), a_sysex_begun_as_the_callback_at_1024_ran(1024, 5)], [Some(1024); 2]);
    // Played from before the loop: the player heard that position in the pre-roll, and the
    // dump stays there either way.
    assert_eq!([a_sysex_begun_as_the_callback_at_1024_ran(0, 1), a_sysex_begun_as_the_callback_at_1024_ran(0, 5)], [Some(2048 - 924 - 480); 2]);
}

#[test]
fn a_sysex_is_not_moved_to_a_note_played_after_it_began_on_another_port() {
    let (mut st, tx, feed) = latent_keyboard_session(480);
    feed.begin_pass();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    (0..3).for_each(|_| st.fill(&mut out, 2));
    // The dump begins, a note comes from another port, and the dump ends: all before the next
    // callback, which renders from 51 072. The note is in the queue ahead of the dump.
    let began = 10_000;
    feed.set_clock(began);
    feed.receive(0, &[0xF0, 0x7E, 0x7F]);
    feed.set_clock(began + micros(300));
    feed.receive(1, &[0x90, 60, 100]);
    feed.set_clock(began + micros(500));
    feed.receive(0, &[0x09, 0x01, 0xF7]);
    feed.set_clock(began + micros(600));
    st.fill(&mut out, 2);
    let (mut rec, mut bytes) = (Vec::new(), midi::RecordedSysex::default());
    feed.take_recorded_sysex(&mut rec, &mut bytes);
    let at = |status: u8| rec.iter().find(|e| e.status == status).map(|e| e.at);
    assert_eq!((at(midi::RecordedMidi::SYSEX), at(0x90)), (Some(51_072 - 600 - 480), Some(51_072 - 300 - 480)), "{rec:?}");
}

#[test]
fn midi_played_outside_a_record_pass_is_kept_for_retrospective_record() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    let mut retro = Vec::new();
    // Stopped: nothing is kept.
    feed.set_clock(5_000);
    feed.receive(0, &[0x90, 60, 100]);
    heard(&mut st, 1);
    feed.set_clock(6_000);
    feed.receive(0, &[0x80, 60, 0]);
    heard(&mut st, 1);
    assert_eq!(feed.take_retro(&mut retro), 0);
    assert!(retro.is_empty(), "nothing is captured while the transport stands still");
    // Playing, not recording: kept where it was heard, as a take would place it.
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 64, 90]);
    st.fill(&mut out, 2);
    feed.receive(0, &[0x80, 64, 0]);
    st.fill(&mut out, 2);
    feed.take_retro(&mut retro);
    assert_eq!(
        retro.iter().map(|e| (e.at, e.status)).collect::<Vec<_>>(),
        [(0, midi::RetroMidi::PLAY), (48_000 + 1023, 0x90), (48_000 + 2047, 0x80)]
    );
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert!(rec.is_empty(), "nothing is recorded outside a pass");
    // Recording: the take gets it, the retrospective queue does not.
    retro.clear();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 67, 90]);
    st.fill(&mut out, 2);
    feed.take_recorded(&mut rec);
    feed.take_retro(&mut retro);
    assert_eq!((rec.len(), retro.len()), (1, 0));
}

#[test]
fn the_stop_of_a_playback_is_marked_after_what_was_played_up_to_it() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    let mut out = vec![0.0f32; 2048];
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    // Released just before Stop: the callback that applies the Stop takes it in first.
    feed.receive(0, &[0x80, 60, 0]);
    tx.send(Cmd::Stop).unwrap();
    let mut retro = Vec::new();
    feed.take_retro(&mut retro);
    assert_eq!(retro.iter().map(|e| e.status).collect::<Vec<_>>(), [midi::RetroMidi::PLAY, 0x90], "the release is still on the way");
    st.fill(&mut out, 2);
    retro.clear();
    feed.take_retro(&mut retro);
    assert_eq!(retro.iter().map(|e| e.status).collect::<Vec<_>>(), [0x80, midi::RetroMidi::STOP]);
    // A Stop while stopped marks nothing; nor does a key played then.
    tx.send(Cmd::Stop).unwrap();
    feed.receive(0, &[0x90, 62, 100]);
    st.fill(&mut out, 2);
    retro.clear();
    feed.take_retro(&mut retro);
    assert!(retro.is_empty(), "{retro:?}");
    // A playback that reaches its end stops there: marked too.
    tx.send(Cmd::Play { id: 0, from: 0, end: Some(1000), looped: None }).unwrap();
    st.fill(&mut out, 2);
    st.fill(&mut out, 2);
    retro.clear();
    feed.take_retro(&mut retro);
    assert_eq!(retro.iter().map(|e| e.status).collect::<Vec<_>>(), [midi::RetroMidi::PLAY, midi::RetroMidi::STOP]);
}

#[test]
fn a_new_play_is_marked_after_what_was_played_before_it() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    let mut out = vec![0.0f32; 2048];
    tx.send(Cmd::Play { id: 1, from: 48_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    // Released, then Stop and Play again (a new document, say) before the next callback: the
    // release was played in the first playback and is ahead of the second one's mark.
    feed.receive(0, &[0x80, 60, 0]);
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Play { id: 2, from: 0, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 64, 100]);
    st.fill(&mut out, 2);
    let mut retro = Vec::new();
    feed.take_retro(&mut retro);
    let marks = |r: &[midi::RetroMidi]| r.iter().map(|e| (e.status, e.play())).collect::<Vec<_>>();
    assert_eq!(
        marks(&retro),
        [(midi::RetroMidi::PLAY, Some(1)), (0x90, None), (0x80, None), (midi::RetroMidi::STOP, None), (midi::RetroMidi::PLAY, Some(2)), (0x90, None)]
    );
    // Playing on from elsewhere is a Play as well.
    tx.send(Cmd::Play { id: 3, from: 96_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    retro.clear();
    feed.take_retro(&mut retro);
    assert_eq!(marks(&retro), [(midi::RetroMidi::PLAY, Some(3))]);
}

#[test]
fn midi_arriving_as_a_playback_is_closed_goes_ahead_of_the_mark() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    let mut out = vec![0.0f32; 2048];
    tx.send(Cmd::Play { id: 1, from: 0, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    // A release that gets in after the callback read the queue and before it applies the Stop,
    // the next Play, or reaches the end of the range.
    let late = |st: &mut AudioState| {
        let mut feed = Some(Arc::clone(&feed));
        st.before_commands = Some(Box::new(move || {
            if let Some(feed) = feed.take() {
                feed.receive(0, &[0x80, 60, 0]);
            }
        }));
    };
    let statuses = || {
        let mut retro = Vec::new();
        assert_eq!(feed.take_retro(&mut retro), 0);
        retro.iter().map(|e| e.status).collect::<Vec<_>>()
    };
    let (play, stop) = (midi::RetroMidi::PLAY, midi::RetroMidi::STOP);
    statuses();
    late(&mut st);
    tx.send(Cmd::Play { id: 2, from: 96_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    assert_eq!(statuses(), [0x80, play]);
    late(&mut st);
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    assert_eq!(statuses(), [0x80, stop]);
    tx.send(Cmd::Play { id: 3, from: 0, end: Some(1500), looped: None }).unwrap();
    st.fill(&mut out, 2);
    late(&mut st);
    statuses();
    st.fill(&mut out, 2);
    assert_eq!(statuses(), [0x80, stop]);
}

#[test]
fn retrospective_midi_goes_back_every_round_the_player_has_not_heard() {
    // The loop is one callback long, the player almost four callbacks behind the render.
    let (mut st, tx, feed) = latent_keyboard_session(480);
    tx.send(Cmd::Play { id: 1, from: 0, end: None, looped: Some(Range::new(0, 128)) }).unwrap();
    let mut out = vec![0.0f32; 256];
    let mut play_key = |st: &mut AudioState, status: u8, callbacks: usize| {
        (0..callbacks).for_each(|_| st.fill(&mut out, 2));
        feed.receive(0, &[status, 60, 100]);
        st.fill(&mut out, 2);
        let mut retro = Vec::new();
        feed.take_retro(&mut retro);
        retro.retain(|e| e.play().is_none());
        retro.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>()
    };
    // Both arrive before anything was heard: at the play start, with no round between them.
    assert_eq!(play_key(&mut st, 0x90, 1), [(0x90, 0)]);
    assert_eq!(play_key(&mut st, 0x80, 1), [(0x80, 0)]);
    // Ten callbacks on, the player hears three rounds behind the one being rendered.
    let heard = play_key(&mut st, 0x90, 6);
    assert_eq!(heard.last(), Some(&(0x90, 128 - 480 + 3 * 128)), "{heard:?}");
}

#[test]
fn retrospective_midi_heard_before_the_first_loop_round_stays_at_the_play_start() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    let mut out = vec![0.0f32; 2048];
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: Some(Range::new(48_000, 96_000)) }).unwrap();
    st.fill(&mut out, 2);
    // Played 2047 frames before the playhead (49 024): before the loop start, with no round
    // before this one. Nothing was heard before the play start.
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(1 + 42_646);
    st.fill(&mut out, 2);
    let mut retro = Vec::new();
    feed.take_retro(&mut retro);
    retro.retain(|e| e.play().is_none());
    assert_eq!(retro.iter().map(|e| e.at).collect::<Vec<_>>(), [48_000]);
    // After the loop went round, the same lateness is the end of the round before.
    for _ in 0..45 {
        st.fill(&mut out, 2);
    }
    feed.receive(0, &[0x80, 60, 0]);
    feed.set_clock(1 + 2 * 42_646);
    st.fill(&mut out, 2);
    retro.clear();
    feed.take_retro(&mut retro);
    assert_eq!(retro.len(), 1);
    assert!(retro[0].at > 90_000, "{:?}", retro);
}

#[test]
fn retrospective_midi_heard_in_a_later_round_comes_after_a_mark_for_each_round_between() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    let mut out = vec![0.0f32; 2048];
    tx.send(Cmd::Play { id: 1, from: 48_000, end: None, looped: Some(Range::new(48_000, 96_000)) }).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(1 + 42_646);
    st.fill(&mut out, 2);
    for _ in 0..45 {
        st.fill(&mut out, 2);
    }
    // Just after the loop went round, played 2047 frames before: heard in the round before,
    // with key 60. No mark goes ahead of it.
    feed.receive(0, &[0x90, 62, 100]);
    feed.set_clock(1 + 2 * 42_646);
    st.fill(&mut out, 2);
    // Two rounds and more on (about 102 000 frames): key 60 is let go. Two marks say it was
    // held over a whole round.
    for _ in 0..100 {
        st.fill(&mut out, 2);
    }
    feed.receive(0, &[0x80, 60, 0]);
    st.fill(&mut out, 2);
    feed.receive(0, &[0x80, 62, 0]);
    st.fill(&mut out, 2);
    let mut retro = Vec::new();
    feed.take_retro(&mut retro);
    let (play, wrap) = (midi::RetroMidi::PLAY, midi::RetroMidi::WRAP);
    assert_eq!(retro.iter().map(|e| e.status).collect::<Vec<_>>(), [play, 0x90, 0x90, wrap, wrap, 0x80, 0x80], "{retro:?}");
    assert!(retro.iter().filter(|e| e.is_wrap()).all(|e| e.at == 96_000), "at the loop end");
    // A new Play counts the rounds anew.
    tx.send(Cmd::Play { id: 2, from: 48_000, end: None, looped: Some(Range::new(48_000, 96_000)) }).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 64, 100]);
    st.fill(&mut out, 2);
    retro.clear();
    feed.take_retro(&mut retro);
    assert_eq!(retro.iter().map(|e| e.status).collect::<Vec<_>>(), [play, 0x90]);
}

#[test]
fn midi_learn_only_performance_messages_reach_the_armed_take() {
    let (mut audio, tx, feed, ..) = keyboard_session();
    let port = feed.ports().assign("Keys");
    feed.set_control_sources([("Keys".into(), 1, 71)], false);
    feed.set_clock(1);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0; 2048];
    audio.fill(&mut out, 2);
    for msg in [[0xb0, 71, 100], [0xb0, 74, 60], [0xb1, 71, 20], [0x90, 60, 100]] {
        feed.receive(port, &msg);
    }
    assert!(heard(&mut audio, 4), "the instrument still receives the note through its render latency");
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0xb0, 74), (0xb1, 71), (0x90, 60)]);
    assert_eq!(feed.control_changes().map(|e| e.event.data1).collect::<Vec<_>>(), [71]);
}

#[test]
fn a_full_midi_queue_releases_the_held_note_and_the_pedal_of_its_port_only() {
    // Either queue overflows: the one from the device (in one callback) and the audio thread's
    // own (over several, which find more than they can play).
    for flood in ["device", "waiting"] {
        let (mut st, _tx, feed, ..) = keyboard_session();
        // Port 0 holds one note with the pedal and one with a key; port 1 holds a key.
        for (port, msg) in [(0, [0xB0, 64, 127]), (0, [0x90, 60, 100]), (0, [0x80, 60, 0]), (0, [0x90, 64, 100]), (1, [0x90, 72, 100])] {
            feed.receive(port, &msg);
        }
        assert!(heard(&mut st, 4));
        // Port 0 floods the queue: a note-off or a pedal-up may be among what does not get through.
        if flood == "device" {
            (0..midi::INCOMING).for_each(|_| feed.receive(0, &[0xB0, 1, 0]));
            feed.receive(0, &[0x80, 64, 0]);
            feed.receive(0, &[0xB0, 64, 0]);
        } else {
            // Its key and pedal stay down: only the loss can end the notes.
            fill_waiting_midi(&mut st, &feed);
        }
        assert_eq!(feed.dropped() > 0, flood == "device", "{flood}: which queue overflowed");
        assert!(heard(&mut st, 60), "{flood}: port 1 still holds its key");
        feed.receive(1, &[0x80, 72, 0]);
        assert!(!heard(&mut st, 60), "{flood}: port 0 holds nothing after its events were dropped");
        // The pedal went too: a new note ends with its key.
        feed.receive(0, &[0x90, 60, 100]);
        assert!(heard(&mut st, 4));
        feed.receive(0, &[0x80, 60, 0]);
        assert!(!heard(&mut st, 60), "{flood}");
    }
}

#[test]
fn a_note_on_queued_before_lost_events_is_not_played_after_the_release() {
    let (mut st, _tx, feed, ..) = keyboard_session();
    // One callback's worth: a key goes down, the flood drops its note-off.
    feed.receive(0, &[0x90, 60, 100]);
    for _ in 0..midi::INCOMING {
        feed.receive(0, &[0xB0, 1, 0]);
    }
    feed.receive(0, &[0x80, 60, 0]);
    assert!(!heard(&mut st, 60), "the note-on went with the events that were dropped");
}

/// The same for the list of events waiting to be played: a note-on that is still in it when a
/// later event of its port no longer fits goes too, as its release may be what did not fit.
#[test]
fn a_waiting_note_on_goes_when_the_list_it_waits_in_overflows() {
    let (mut st, _tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    // The first callback takes the feed.
    heard(&mut st, 1);
    let flood = |n: usize| (0..n).for_each(|_| feed.receive(0, &[0xB0, 1, 0]));
    // The key goes down behind a callback's worth of controllers, and more follow: it waits.
    flood(midi::INCOMING - 1);
    feed.receive(0, &[0x90, 60, 100]);
    heard(&mut st, 1);
    flood(midi::INCOMING);
    assert!(!heard(&mut st, 1), "the note-on is still waiting");
    // Its release finds the list full.
    flood(midi::INCOMING - 1);
    feed.receive(0, &[0x80, 60, 0]);
    assert!(!heard(&mut st, 60), "the note-on went with the release that did not fit");
    assert_eq!(feed.dropped(), 0, "the queue from the devices held them all");
}

/// The list is full because of port 0, but the event that finds it full can be one of port 1, which sent little: port 0
/// is the one that lets go of its notes.
#[test]
fn a_port_that_fills_the_waiting_list_does_not_cut_the_notes_of_another() {
    for lead in 0..2 {
        let (mut st, _tx, feed, ..) = keyboard_session();
        feed.set_clock(1);
        feed.receive(0, &[0x90, 64, 100]);
        feed.receive(1, &[0x90, 72, 100]);
        assert!(heard(&mut st, 4));
        for _ in 0..callback::MIDI_WAITING / midi::INCOMING {
            (0..midi::INCOMING).for_each(|_| feed.receive(0, &[0xB0, 1, 0]));
            heard(&mut st, 1);
        }
        // Now the two take turns, port 1 on the even or the odd places: one of the two times it finds the list full.
        (0..lead).for_each(|_| feed.receive(0, &[0xB0, 1, 0]));
        for _ in 0..midi::INCOMING / 2 - 1 {
            feed.receive(1, &[0xB0, 1, 0]);
            feed.receive(0, &[0xB0, 1, 0]);
        }
        assert!(heard(&mut st, 60), "lead {lead}: port 1 still holds its key");
        assert_eq!(feed.dropped(), 0, "the queue from the devices held them all");
        feed.receive(1, &[0x80, 72, 0]);
        assert!(!heard(&mut st, 60), "lead {lead}: port 0 let go of its key");
    }
}

#[test]
fn keys_held_while_nothing_listens_or_the_port_closes_do_not_stay_on() {
    let (mut st, tx, feed, mut s, t) = keyboard_session();
    feed.receive(0, &[0x90, 60, 100]);
    assert!(heard(&mut st, 4));
    // The track leaves record with the key down; its note-off comes while nothing listens.
    s.track_mut(t).unwrap().mixer.record_arm = false;
    tx.send(Cmd::Session(Arc::new(s.clone()), Vec::new(), None)).unwrap();
    heard(&mut st, 2);
    feed.receive(0, &[0x80, 60, 0]);
    heard(&mut st, 2);
    s.track_mut(t).unwrap().mixer.record_arm = true;
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    assert!(!heard(&mut st, 60), "the note does not come back");
    // The device is unplugged with a key down: no note-off will come.
    feed.receive(0, &[0x90, 62, 100]);
    assert!(heard(&mut st, 4));
    feed.port_lost(0);
    assert!(!heard(&mut st, 60));
}

#[test]
fn lost_midi_input_is_written_into_the_take() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    feed.receive(0, &[0x90, 60, 100]);
    heard(&mut st, 2);
    for _ in 0..midi::INCOMING {
        feed.receive(0, &[0xB0, 1, 0]);
    }
    feed.receive(0, &[0x80, 60, 0]);
    heard(&mut st, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let lost: Vec<&midi::RecordedMidi> = rec.iter().filter(|e| e.is_lost()).collect();
    assert_eq!(lost.iter().map(|e| e.port).collect::<Vec<_>>(), [0], "one entry for the port that lost input");
    assert_eq!((rec[0].status, rec[0].data1), (0x90, 60));
    assert!(lost[0].at >= rec[0].at, "the held note ends at or after its start");
    assert!(!rec.iter().any(|e| e.status == 0x80), "its note-off was among the dropped events");
    assert!(feed.dropped() > 0);
}

/// The MIDI Keyboard window closing during a pass is written into the take as the close; a drop
/// from a full queue on its port before that stays a loss.
#[test]
fn the_keyboard_window_closing_and_its_queue_overflowing_are_told_apart_in_the_take() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_keyboard_open(true);
    let kb = feed.ports().assign(midi::KEYBOARD_PORT);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    feed.receive(kb, &[0x90, 60, 100]);
    heard(&mut st, 2);
    // The window's queue overflows: a loss.
    for _ in 0..midi::INCOMING {
        feed.receive(kb, &[0xB0, 1, 0]);
    }
    feed.receive(kb, &[0x90, 61, 100]);
    heard(&mut st, 2);
    // The window closes: the close.
    feed.receive(kb, &[0x90, 62, 100]);
    heard(&mut st, 2);
    feed.set_keyboard_open(false);
    heard(&mut st, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let marks: Vec<u8> = rec.iter().filter(|e| e.is_lost() && e.port == kb).map(|e| e.data1).collect();
    assert_eq!(marks, [0, midi::RecordedMidi::WINDOW_CLOSED], "the overflow is a loss, the close is the close");
}

#[test]
fn live_midi_keeps_its_order_and_its_time_at_another_device_rate() {
    // The device runs at 96 kHz, the session at 48 kHz: a callback of 1024 device frames is 512
    // session frames, and that is the delay every event gets.
    let (_, tx, feed, s, _) = keyboard_session();
    feed.set_clock(1);
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx2, rx) = channel();
    drop(tx);
    let mut st = AudioState::new(rx, shared, Arc::new(s), 96_000.0, channel().0);
    tx2.send(Cmd::Midi(Arc::clone(&feed))).unwrap();
    tx2.send(Cmd::Recording(true, 0)).unwrap();
    tx2.send(Cmd::Play { id: 0, from: 10_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    for note in [60, 62, 64, 65] {
        feed.receive(0, &[0x90, note, 100]);
    }
    for _ in 0..3 {
        st.fill(&mut out, 2);
    }
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| e.data1).collect::<Vec<_>>(), [60, 62, 64, 65], "in the order they arrived");
    assert!(rec.windows(2).all(|w| w[0].at <= w[1].at), "and in time order: {rec:?}");
    // They arrived as the second callback started, at 10 000 + 512: the player had heard the frame
    // before.
    assert!(rec.iter().all(|e| e.at == 10_000 + 511), "{rec:?}");
}

#[test]
fn the_last_device_going_away_during_a_record_pass_is_written_into_the_take() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    feed.receive(0, &[0xB0, 64, 127]);
    feed.receive(0, &[0x90, 60, 100]);
    assert!(heard(&mut st, 4));
    // Unplugged with the key and the pedal down: no port is open any more.
    feed.port_lost(0);
    feed.set_connected(0);
    assert!(!heard(&mut st, 60), "nothing is left sounding");
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let lost: Vec<&midi::RecordedMidi> = rec.iter().filter(|e| e.is_lost()).collect();
    assert_eq!(lost.iter().map(|e| e.port).collect::<Vec<_>>(), [0], "once, for the port that went");
    assert!(lost[0].at >= rec[1].at, "the note that was held ends there");
    // Playing on without a device adds nothing to the take.
    heard(&mut st, 10);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert!(rec.is_empty());
}

#[test]
fn a_note_played_just_before_stop_is_in_the_take_and_the_end_of_the_pass_is_acknowledged() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The key goes down, and Stop arrives before the audio thread runs again: the note has not
    // been played yet (it waits out its delay), but it belongs to the pass.
    feed.receive(0, &[0x90, 60, 100]);
    let pass = feed.end_pass();
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert!(rec.is_empty() && !feed.captured(pass), "the audio thread has not seen the stop yet");
    st.fill(&mut out, 2);
    assert!(feed.captured(pass), "it says when everything up to the stop is written down");
    feed.take_recorded(&mut rec);
    // The pass stopped at 1024, where its range ends: the key is the last thing inside it.
    assert_eq!(rec.iter().map(|e| (e.status, e.data1, e.at)).collect::<Vec<_>>(), [(0x90, 60, 1023)]);
    assert_eq!(feed.stopped_at(pass), Some(1024), "the answer says where the pass stopped");
    // What is played after the stop is not part of it.
    feed.receive(0, &[0x80, 60, 0]);
    st.fill(&mut out, 2);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert!(rec.is_empty());
}

#[test]
fn the_recorded_position_does_not_move_with_the_size_of_later_callbacks() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let (mut long, mut short) = (vec![0.0f32; 2048], vec![0.0f32; 256]);
    st.fill(&mut long, 2);
    // Arrives before a callback of 1024 frames, so it is due 1024 frames later; the callbacks
    // that follow are 128 frames long.
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut long, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.len(), 1, "written down when it is taken, not when it is played");
    assert_eq!(rec[0].at, 1023);
    let mut sounded = false;
    for _ in 0..40 {
        st.fill(&mut short, 2);
        sounded |= short.iter().any(|x| x.abs() > 0.003);
    }
    assert!(sounded, "and it is still played");
    feed.take_recorded(&mut rec);
    assert_eq!(rec.len(), 1, "once");
}

#[test]
fn more_events_than_a_callback_can_play_are_still_all_recorded() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let flood = fill_waiting_midi(&mut st, &feed);
    feed.receive(0, &[0x80, 60, 0]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.len(), flood + 2, "the take has them all");
    assert!(!rec.iter().any(|e| e.is_lost()), "nothing is missing from it, so it is not marked incomplete");
    assert_eq!((rec[0].status, rec.last().unwrap().status), (0x90, 0x80));
    assert!(!heard(&mut st, 60), "what could not be played ended the port's notes");
}

#[test]
fn what_a_port_sends_after_it_lost_input_is_kept_and_follows_the_loss_in_the_take() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    heard(&mut st, 1);
    // A key goes down, the port loses its input (the device is replugged: the key's release
    // will not come), and the device then plays another key. All before the next callback.
    feed.receive(0, &[0x90, 60, 100]);
    std::thread::sleep(std::time::Duration::from_millis(2));
    feed.port_lost(0);
    std::thread::sleep(std::time::Duration::from_millis(2));
    feed.receive(0, &[0x90, 64, 100]);
    assert!(heard(&mut st, 60), "the key pressed after the loss plays, and is still held");
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(
        rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(),
        [(0x90, 60), (midi::RecordedMidi::LOST, 0), (0x90, 64)],
        "the loss ends the first note in the take, not the one played after it"
    );
    assert!(rec.windows(2).all(|w| w[0].at <= w[1].at), "{rec:?}");
    // Only that second key is down: its release leaves nothing sounding.
    feed.receive(0, &[0x80, 64, 0]);
    assert!(!heard(&mut st, 60), "the key from before the loss was not played after the release");
}

#[test]
fn the_age_of_a_midi_event_is_counted_at_the_transport_speed() {
    let (_, tx, feed, s, _) = keyboard_session();
    drop(tx);
    // Half speed: the playhead covers 24 000 session frames a second.
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(500),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, shared, Arc::new(s), 48_000.0, channel().0);
    tx.send(Cmd::Midi(Arc::clone(&feed))).unwrap();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The event waits 20 ms for its callback: 480 session frames at half speed, not 960.
    let before = std::time::Instant::now();
    feed.receive(0, &[0x90, 60, 100]);
    std::thread::sleep(std::time::Duration::from_millis(20));
    st.fill(&mut out, 2);
    let waited = before.elapsed().as_secs_f64();
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.len(), 1);
    // The second callback starts at 48 000 + 512 (1024 device frames at half speed).
    let at = 48_000 + 512;
    let oldest = at - (waited * 24_000.0).ceil() as i64 - 1;
    assert!((oldest..=at - 480).contains(&rec[0].at), "{} is not within {oldest}..={}", rec[0].at, at - 480);
}

#[test]
fn loop_recording_says_in_the_take_where_the_loop_went_round() {
    let (mut st, tx, feed, ..) = keyboard_session();
    // The feed's clock stands still, so every event is taken at the very start of its callback.
    feed.set_clock(1);
    // The loop is four callbacks long.
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 4096)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // A key goes down at about 1024 in the first round and up at about 2048 in the second: later
    // on the timeline, but a round apart.
    feed.receive(0, &[0x90, 60, 100]);
    for _ in 0..5 {
        st.fill(&mut out, 2);
    }
    feed.receive(0, &[0x80, 60, 0]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| e.status).collect::<Vec<_>>(), [0x90, midi::RecordedMidi::WRAP, 0x80]);
    assert!(rec[1].is_wrap() && !rec[1].is_lost());
    assert_eq!((rec[0].at, rec[2].at), (1023, 2047), "{rec:?}");
    // A key pressed while the playhead stands at the end of the loop stays inside the loop: just
    // before its end, in the round that is ending, or at its start, after the mark. Never at
    // the end itself, where the take would leave it out.
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 62, 100]);
    st.fill(&mut out, 2);
    st.fill(&mut out, 2);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().filter(|e| e.is_wrap()).count(), 1, "the loop went round once: {rec:?}");
    let key = rec.iter().position(|e| e.status == 0x90).unwrap();
    let before_the_mark = key == 0;
    assert_eq!(rec.len(), 2, "{rec:?}");
    assert!(if before_the_mark { (4096 - 64..4096).contains(&rec[key].at) } else { rec[key].at == 0 }, "{rec:?}");
}

#[test]
fn the_late_answer_to_an_earlier_pass_does_not_end_the_wait_for_a_later_one() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    // Two passes end before the audio thread runs; it then sees only the first Stop.
    let (first, second) = (feed.end_pass(), feed.end_pass());
    tx.send(Cmd::Recording(false, first)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(first) && !feed.captured(second), "the second pass is not written down yet");
    tx.send(Cmd::Recording(false, second)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(second));
    // Switching recording off without a pass (a session reset) answers nobody.
    let third = feed.end_pass();
    tx.send(Cmd::Recording(false, 0)).unwrap();
    st.fill(&mut out, 2);
    assert!(!feed.captured(third));
}

#[test]
fn one_ports_loss_does_not_take_along_what_another_port_sent_before_it() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    heard(&mut st, 1);
    let pause = || std::thread::sleep(std::time::Duration::from_millis(2));
    // Port 0 loses its input and then plays a new key. After that port 1 loses its input, with
    // a key down. All within one callback.
    feed.receive(0, &[0x90, 60, 100]);
    pause();
    feed.port_lost(0);
    pause();
    feed.receive(0, &[0x90, 64, 100]);
    feed.receive(1, &[0x90, 72, 100]);
    pause();
    feed.port_lost(1);
    assert!(heard(&mut st, 60), "port 0's key from after its own loss plays: port 1's later loss is not its loss");
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let lost = midi::RecordedMidi::LOST;
    assert_eq!(
        rec.iter().map(|e| (e.port, e.status, e.data1)).collect::<Vec<_>>(),
        [(0, 0x90, 60), (0, lost, 0), (0, 0x90, 64), (1, 0x90, 72), (1, lost, 0)],
        "each port's mark is where that port lost its input"
    );
    assert!(rec.windows(2).all(|w| w[0].at <= w[1].at), "{rec:?}");
    // Only port 0's second key sounds: its release leaves nothing.
    feed.receive(0, &[0x80, 64, 0]);
    assert!(!heard(&mut st, 60));
}

#[test]
fn a_loss_met_in_the_queue_is_not_taken_for_a_second_loss_by_the_next_callback() {
    // `late`: the port's flag is raised after the callback has read the flags (it drains the
    // queue meanwhile, and a new note gets in), so only the next callback sees it.
    for late in [false, true] {
        let (mut st, tx, feed, ..) = keyboard_session();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        heard(&mut st, 1);
        // Port 1 fills the queue, and a release of port 0 does not fit.
        for _ in 0..midi::INCOMING {
            feed.receive(1, &[0xB0, 1, 0]);
        }
        feed.receive(0, &[0x80, 60, 0]);
        let flag = if late { feed.take_lost() } else { 0 };
        // The queue is drained down to a few events, and port 0 plays a new key.
        assert_eq!(std::iter::from_fn(|| feed.next()).take(midi::INCOMING - 8).count(), midi::INCOMING - 8);
        std::thread::sleep(std::time::Duration::from_millis(2));
        feed.receive(0, &[0x90, 64, 100]);
        heard(&mut st, 1);
        feed.put_back_lost(flag);
        assert!(heard(&mut st, 60), "late {late}: the key pressed after the loss is still held");
        let mut rec = Vec::new();
        feed.take_recorded(&mut rec);
        let port0: Vec<(u8, u8)> = rec.iter().filter(|e| e.port == 0).map(|e| (e.status, e.data1)).collect();
        assert_eq!(port0, [(midi::RecordedMidi::LOST, 0), (0x90, 64)], "late {late}: one mark, before the new key");
        feed.receive(0, &[0x80, 64, 0]);
        assert!(!heard(&mut st, 60), "late {late}");
    }
}

#[test]
fn a_loop_pass_stopped_at_the_end_of_the_loop_does_not_start_another_round() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 4096)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    // Three more callbacks: the playhead stands exactly at the end of the loop.
    for _ in 0..3 {
        st.fill(&mut out, 2);
    }
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 4096);
    // Another key, and Stop, before the audio thread runs again.
    feed.receive(0, &[0x90, 62, 100]);
    let pass = feed.end_pass();
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    // The loop never went round, and the take does not say it did: with a mark, the first key
    // (held to the stop at the loop end) would count as held into a second round.
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0x90, 60), (0x90, 62)], "{rec:?}");
    assert!(rec.iter().all(|e| e.at < 4096), "both keys are inside the loop: {rec:?}");
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 4096, "the pass stopped at the loop end");
    assert_eq!(feed.stopped_at(pass), Some(4096), "and the answer says so");
}

/// The filter reads into the next round of the loop before the player is there. The round begins
/// where it is played.
#[test]
fn a_loop_pass_on_a_device_at_another_rate_goes_round_when_the_player_does() {
    let (mut st, tx, feed, ..) = keyboard_session();
    // A callback of 1024 device frames is 512 session frames.
    st.device_rate = 96_000.0;
    feed.set_clock(1);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 1024)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    let mut positions = Vec::new();
    for note in [60, 62, 64] {
        st.fill(&mut out, 2);
        positions.push(st.shared.position.load(Ordering::Relaxed));
        feed.receive(0, &[0x90, note, 100]);
    }
    assert_eq!(positions, [512, 1024, 512], "the playhead stands at the loop end until the next round plays");
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    // Each key arrived as a callback started, when the player had heard the frame before it.
    let took: Vec<_> = rec.iter().map(|e| (e.status, e.data1, e.at)).collect();
    assert_eq!(took, [(0x90, 60, 511), (0x90, 62, 1023), (midi::RecordedMidi::WRAP, 0, 1024), (0x90, 64, 511)]);
}

/// Halfway between two frames the playhead is at the later one: the one before was played.
#[test]
fn the_playhead_is_in_the_next_round_of_the_loop_once_a_frame_of_it_was_played() {
    let (mut st, tx, ..) = keyboard_session();
    st.device_rate = 96_000.0;
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 1024)) }).unwrap();
    // The session frames 0 to 1023.5, and frame 0 again.
    st.fill(&mut vec![0.0f32; 2 * 2049], 2);
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 1);
}

#[test]
fn a_pass_stays_owed_through_a_stalled_callback_whatever_the_devices_do() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    assert!(!feed.pass_owed());
    // Pass A records a key; then its only device is unplugged, and Stop follows.
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    feed.port_lost(0);
    feed.set_connected(0);
    let a = feed.end_pass();
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Recording(false, a)).unwrap();
    // The audio callback stalls: it has not seen the Stop. The device comes back and a key is
    // played. Pass A is still owed, so pass B must not start: this key would be written down
    // with pass A's state, at pass A's position.
    assert!(feed.pass_owed() && !feed.captured(a));
    feed.set_connected(1);
    feed.receive(0, &[0x90, 72, 100]);
    assert!(feed.pass_owed(), "a device coming back changes nothing");
    // The callback runs again: pass A is confirmed, and only then may B start.
    st.fill(&mut out, 2);
    assert!(feed.captured(a) && !feed.pass_owed());
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    // What reached the take belongs to pass A (the UI clears it when B starts).
    assert!(rec.iter().all(|e| e.at <= 2048), "{rec:?}");
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 96_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 74, 100]);
    st.fill(&mut out, 2);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| e.data1).collect::<Vec<_>>(), [74]);
    assert!(rec[0].at >= 96_000, "pass B's key is at pass B's position: {}", rec[0].at);
    // An engine that is replaced no longer owes its passes.
    let b = feed.end_pass();
    assert!(feed.pass_owed());
    feed.forgive_passes();
    assert!(!feed.pass_owed() && feed.captured(b));
    assert_eq!(feed.stopped_at(b), None, "nobody said where that pass stopped");
}

#[test]
fn a_loop_pass_says_where_it_stopped_with_its_answer_not_where_the_engine_is_later() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 4096)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    // Three callbacks: the playhead is at 3072, one callback before the loop end. A key is held.
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    st.fill(&mut out, 2);
    // Recording ends while playback goes on: in the callback that hears of it the loop goes
    // round, with recording off, so no mark of that round is in the take.
    let pass = feed.end_pass();
    assert_eq!(feed.stopped_at(pass), None, "not confirmed yet");
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 1023)], "no round is marked: {rec:?}");
    // The engine is in the next round by now. The stop that goes with the take is in the first.
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 1024);
    assert_eq!(feed.stopped_at(pass), Some(3072));
}

#[test]
fn what_is_played_after_stop_is_not_in_the_take_however_late_the_audio_thread_hears_of_it() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // A controller before Stop and a key after it, both before the audio thread runs again
    // (playback goes on: only recording ends). The key is the only thing that can sound.
    feed.set_clock(1_000);
    feed.receive(0, &[0xB0, 1, 64]);
    feed.set_clock(2_000);
    let pass = feed.end_pass();
    feed.set_clock(3_000);
    feed.receive(0, &[0x90, 62, 100]);
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0xB0, 1)], "the key from after the Stop is not recorded");
    assert!(heard(&mut st, 4), "but it is played");
}

#[test]
fn a_note_that_arrives_between_the_queue_being_read_and_the_stop_is_in_the_take() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The callback has read the MIDI queue (empty). Before it reads its commands a key goes
    // down and Stop follows: the key was played before the Stop, so the pass is not confirmed
    // without it.
    let ended = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (f, tx2, e) = (Arc::clone(&feed), tx.clone(), Arc::clone(&ended));
    st.before_commands = Some(Box::new(move || {
        if e.load(Ordering::Relaxed) == 0 {
            f.receive(0, &[0x90, 60, 100]);
            let pass = f.end_pass();
            e.store(pass, Ordering::Relaxed);
            let _ = tx2.send(Cmd::Recording(false, pass));
        }
    }));
    st.fill(&mut out, 2);
    let pass = ended.load(Ordering::Relaxed);
    assert!(pass != 0 && feed.captured(pass), "confirmed in the same callback");
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1, e.at)).collect::<Vec<_>>(), [(0x90, 60, 1023)]);
    assert!(feed.stopped_at(pass).is_some_and(|stop| rec[0].at < stop), "inside the range that ends at the stop");
}

#[test]
fn a_port_closed_after_its_overflow_keeps_a_mark_for_each_loss() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    heard(&mut st, 1);
    // Port 1 fills the queue, and a release of port 0 does not fit.
    feed.set_clock(1_000);
    for _ in 0..midi::INCOMING {
        feed.receive(1, &[0xB0, 1, 0]);
    }
    feed.receive(0, &[0x80, 60, 0]);
    // The queue is drained down to a few events, port 0 plays a new key (the mark of the
    // overflow goes in ahead of it), and then port 0 is unplugged. All before the next callback.
    assert_eq!(std::iter::from_fn(|| feed.next()).take(midi::INCOMING - 8).count(), midi::INCOMING - 8);
    feed.set_clock(2_000);
    feed.receive(0, &[0x90, 64, 100]);
    feed.set_clock(3_000);
    feed.port_lost(0);
    feed.set_clock(4_000);
    assert!(!heard(&mut st, 60), "the key from before the port went is not left sounding");
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let lost = midi::RecordedMidi::LOST;
    let port0: Vec<(u8, u8)> = rec.iter().filter(|e| e.port == 0).map(|e| (e.status, e.data1)).collect();
    assert_eq!(port0, [(lost, 0), (0x90, 64), (lost, 0)], "the new key ends where the port went, not at the end of the take");
    assert!(rec.windows(2).all(|w| w[0].at <= w[1].at), "{rec:?}");
}

#[test]
fn a_loss_told_by_the_ports_flag_is_not_written_again_when_its_mark_arrives() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    heard(&mut st, 1);
    // Port 1 fills the queue, and a release of port 0 does not fit. Nothing more arrives before
    // the callback: it learns of the loss from the port's flag.
    feed.set_clock(1_000);
    for _ in 0..midi::INCOMING {
        feed.receive(1, &[0xB0, 1, 0]);
    }
    feed.receive(0, &[0x80, 60, 0]);
    heard(&mut st, 1);
    // The mark of that overflow gets into the queue only now, ahead of the next event.
    feed.set_clock(2_000);
    feed.receive(0, &[0x90, 64, 100]);
    heard(&mut st, 1);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let lost = midi::RecordedMidi::LOST;
    let port0 = |rec: &[midi::RecordedMidi]| rec.iter().filter(|e| e.port == 0).map(|e| (e.status, e.data1)).collect::<Vec<_>>();
    assert_eq!(port0(&rec), [(lost, 0), (0x90, 64)], "one mark for one loss");
    // Another loss of the same port is another mark.
    feed.set_clock(3_000);
    feed.port_lost(0);
    heard(&mut st, 1);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert_eq!(port0(&rec), [(lost, 0)]);
}

#[test]
fn a_release_taken_by_a_shorter_callback_is_not_played_before_its_note_on() {
    let (mut st, _tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    let (mut long, mut mid, mut short) = (vec![0.0f32; 1536], vec![0.0f32; 512], vec![0.0f32; 256]);
    // 768 frames: two blocks of 512 are rendered, and 256 frames wait for the next callback.
    st.fill(&mut long, 2);
    // The key goes down before a callback of 256 frames, which plays those frames and renders
    // nothing: the note-on is still waiting, 256 frames from due.
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut mid, 2);
    // The key goes up before a callback of 128 frames. Counted from that callback alone the
    // release would be due first, the instrument would ignore it, and the note would stay on.
    feed.receive(0, &[0x80, 60, 0]);
    // What the engine is handed, block by block (a callback that renders nothing leaves the
    // last block's list in place: the same list twice is one block).
    let mut handed: Vec<Vec<u8>> = Vec::new();
    for _ in 0..500 {
        st.fill(&mut short, 2);
        let block: Vec<u8> = st.mix.midi.iter().map(|e| e.status).collect();
        if !block.is_empty() && handed.last() != Some(&block) {
            handed.push(block);
        }
    }
    assert_eq!(handed.concat(), [0x90, 0x80], "both reach the instrument, the note-on first");
    assert!(st.mix.midi.windows(2).all(|w| w[0].offset <= w[1].offset));
    let sounding = (0..40).any(|_| {
        st.fill(&mut short, 2);
        short.iter().any(|x| x.abs() > 0.003)
    });
    assert!(!sounding, "the note ended with its release");
}

#[test]
fn a_short_loop_that_goes_round_several_times_in_a_callback_marks_one_round_between_two_events_a_round_apart() {
    let (mut st, tx, feed, ..) = keyboard_session();
    // The loop is 128 frames, a callback 512: four rounds to a callback.
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 128)) }).unwrap();
    let mut out = vec![0.0f32; 1024];
    feed.set_clock(0);
    st.fill(&mut out, 2);
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 128, "the playhead stands at the loop end, after three rounds");
    // A key goes down 160 frames before the next callback (in the round before the last, at
    // about 96) and up 112 frames before it (in the last round, at about 16).
    feed.set_clock(16_667);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(17_667);
    feed.receive(0, &[0x80, 60, 0]);
    feed.set_clock(20_000);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let wrap = midi::RecordedMidi::WRAP;
    // The rounds before the key press come first; one round lies between press and release, so
    // the note is the end of the loop and its start, not the whole loop.
    assert_eq!(rec.iter().map(|e| e.status).collect::<Vec<_>>(), [wrap, wrap, 0x90, wrap, 0x80], "{rec:?}");
    assert!((95..=98).contains(&rec[2].at) && (15..=18).contains(&rec[4].at), "{rec:?}");
}

#[test]
fn a_note_played_before_the_transport_stop_is_in_the_take_when_the_end_of_the_pass_comes_a_callback_later() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The callback has read the MIDI queue. A key goes down, and the transport is stopped: that
    // command is read in this callback, the one that ends the pass only in the next.
    let (f, tx2) = (Arc::clone(&feed), tx.clone());
    let mut once = true;
    st.before_commands = Some(Box::new(move || {
        if std::mem::take(&mut once) {
            f.receive(0, &[0x90, 60, 100]);
            let _ = tx2.send(Cmd::Stop);
        }
    }));
    st.fill(&mut out, 2);
    let pass = feed.end_pass();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1, e.at)).collect::<Vec<_>>(), [(0x90, 60, 1023)]);
    assert_eq!(feed.stopped_at(pass), Some(1024), "the key is inside the range that ends at the stop");
}

#[test]
fn what_is_played_after_record_is_in_the_take_before_the_audio_thread_hears_of_the_pass() {
    let (mut st, tx, feed, ..) = keyboard_session();
    // Playing, not recording.
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // A key before Record and one after it, both before the audio thread runs again.
    feed.set_clock(1_000);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(2_000);
    feed.begin_pass();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    feed.set_clock(3_000);
    feed.receive(0, &[0x90, 62, 100]);
    st.fill(&mut out, 2);
    // The pass goes on as usual, and the next one does not start early.
    feed.receive(0, &[0x80, 62, 0]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0x90, 62), (0x80, 62)], "not the key from before Record");
    tx.send(Cmd::Recording(false, 0)).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 64, 100]);
    st.fill(&mut out, 2);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert!(rec.is_empty(), "{rec:?}");
}

/// The take of a pass begun from stop at 48 000 whose start and Play the audio thread reads late,
/// `apart` callbacks from each other: (status, key, position).
fn take_of_a_slow_start(apart: usize) -> Vec<(u8, u8, Samples)> {
    let (mut st, tx, feed, ..) = keyboard_session();
    // The playhead was left somewhere else by an earlier playback.
    tx.send(Cmd::Play { id: 0, from: 96_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    feed.set_clock(1_000);
    feed.receive(0, &[0x90, 59, 100]);
    feed.set_clock(2_000);
    feed.begin_pass_from(48_000);
    // Two callbacks run before they hear of the pass.
    feed.set_clock(3_000);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    feed.receive(0, &[0x80, 60, 0]);
    feed.receive(0, &[0x90, 62, 100]);
    st.fill(&mut out, 2);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    for _ in 0..apart {
        st.fill(&mut out, 2);
        feed.receive(0, &[0x90, 64, 100]);
    }
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    feed.set_clock(24_000);
    feed.receive(0, &[0x80, 62, 0]);
    st.fill(&mut out, 2);
    let pass = feed.end_pass();
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    // After the pass nothing goes into its take, also with the transport stopped.
    feed.set_clock(48_000);
    feed.receive(0, &[0x90, 65, 100]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    rec.iter().map(|e| (e.status, e.data1, e.at)).collect()
}

#[test]
fn what_is_played_after_record_and_before_the_transport_starts_is_at_the_start_of_the_take() {
    let at = 48_000;
    for apart in [0, 1] {
        let rec = take_of_a_slow_start(apart);
        let (last, early) = rec.split_last().expect("the take holds the notes");
        let mut keys = vec![(0x90, 60, at), (0x80, 60, at), (0x90, 62, at)];
        keys.extend(std::iter::repeat_n((0x90, 64, at), apart));
        assert_eq!(early, keys, "the key from before Record stays out, {apart} callbacks between Record and Play");
        assert_eq!((last.0, last.1), (0x80, 62));
        assert!(last.2 > at, "played once the transport ran: {last:?}");
    }
}

/// The audio thread still plays a selection to its end when Stop is pressed and a pass is begun further on.
#[test]
fn what_is_played_before_the_transport_starts_is_kept_while_an_earlier_playback_with_an_end_still_runs() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    tx.send(Cmd::Play { id: 0, from: 0, end: Some(24_000), looped: None }).unwrap();
    st.fill(&mut out, 2);
    tx.send(Cmd::Stop).unwrap();
    feed.begin_pass_from(48_000);
    feed.receive(0, &[0x90, 60, 100]);
    // It takes in what was played before it reads the Stop.
    st.fill(&mut out, 2);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.data1, e.at)).collect::<Vec<_>>(), [(60, 48_000)]);
}

/// Play and Stop read by one callback and the end of the pass by the next: it never ran either.
#[test]
fn a_pass_whose_end_is_read_a_callback_after_its_stop_never_ran() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    feed.begin_pass_from(48_000);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    let pass = feed.end_pass();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.stopped_before_it_ran());
}

#[test]
fn a_pass_stopped_before_the_audio_thread_heard_of_it_ends_at_its_start() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Play { id: 0, from: 96_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    feed.set_clock(1_000);
    feed.begin_pass_from(48_000);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    // The key arrives after the callback has looked at the queue, with the commands waiting.
    let keys = Arc::clone(&feed);
    let mut once = Some(());
    st.before_commands = Some(Box::new(move || {
        if once.take().is_some() {
            keys.receive(0, &[0x90, 60, 100]);
        }
    }));
    let pass = feed.end_pass();
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert_eq!(feed.stopped_at(pass), Some(48_000), "not where the playhead stood before");
    assert_eq!(feed.stopped_rendered_at(pass), Some(48_000), "nor how far that one had got");
    assert!(feed.stopped_before_it_ran());
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.data1, e.at)).collect::<Vec<_>>(), [(60, 48_000)]);
}

/// The heard position is still at the start then, an output latency behind.
#[test]
fn a_pass_stopped_within_the_first_output_latency_has_left_its_start() {
    let (mut st, tx, feed) = latent_keyboard_session(9_600);
    feed.begin_pass_from(48_000);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    let pass = feed.end_pass();
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert_eq!(feed.stopped_at(pass), Some(48_000));
    assert!(!feed.stopped_before_it_ran());
}

#[test]
fn a_loss_in_a_pass_begun_from_stop_while_the_queue_is_being_read_is_in_the_take() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    feed.set_clock(1_000);
    let ui = Arc::clone(&feed);
    let mut once = Some(());
    st.before_capture = Some(Box::new(move || {
        if once.take().is_some() {
            ui.begin_pass_from(48_000);
            let _ = tx.send(Cmd::Recording(true, 0));
            let _ = tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None });
            ui.receive(0, &[0x90, 60, 100]);
            ui.port_lost(0);
        }
    }));
    st.fill(&mut out, 2);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let rec: Vec<_> = rec.iter().map(|e| (e.status, e.at)).collect();
    assert_eq!(rec, [(0x90, 48_000), (midi::RecordedMidi::LOST, 48_000)], "the key ends where its keyboard went");
}

#[test]
fn a_pass_the_old_audio_engine_never_heard_of_records_nothing_in_the_next_one() {
    let (mut st, _tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    feed.begin_pass_from(48_000);
    feed.end_pass();
    feed.forgive_passes();
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert!(rec.is_empty(), "{rec:?}");
}

#[test]
fn an_overflow_before_stop_is_in_the_take_when_the_port_closes_after_it() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    feed.set_clock(500);
    feed.receive(0, &[0x90, 60, 100]);
    heard(&mut st, 2);
    // Port 1 fills the queue and port 0's release does not fit. Stop. Then port 0 is unplugged,
    // before the audio thread has run: its time of loss is now after the Stop.
    feed.set_clock(1_000);
    for _ in 0..midi::INCOMING {
        feed.receive(1, &[0xB0, 1, 0]);
    }
    feed.receive(0, &[0x80, 60, 0]);
    feed.set_clock(2_000);
    let pass = feed.end_pass();
    feed.set_clock(3_000);
    feed.port_lost(0);
    tx.send(Cmd::Recording(false, pass)).unwrap();
    heard(&mut st, 1);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let port0: Vec<(u8, u8)> = rec.iter().filter(|e| e.port == 0).map(|e| (e.status, e.data1)).collect();
    assert_eq!(port0, [(0x90, 60), (midi::RecordedMidi::LOST, 0)], "the dropped release is marked: the take is not complete");
}

#[test]
fn a_session_at_another_sample_rate_is_rendered_at_that_rate_from_the_callback_that_installs_it() {
    let (mut st, tx, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The device runs at 48 kHz. A 96 kHz session takes two session frames to a device frame.
    let s = soundcraft_model::Session::new("t", soundcraft_time::SampleRate::new(96_000).unwrap());
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 2048, "1024 device frames");
}

#[test]
fn a_speed_change_during_a_callback_does_not_split_what_it_renders_at_from_what_it_keeps() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(0);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 1024);
    // Half speed is asked for while the callback runs, after it has read the speed.
    let shared = Arc::clone(&st.shared);
    st.before_commands = Some(Box::new(move || shared.speed.store(500, Ordering::Relaxed)));
    st.fill(&mut out, 2);
    st.before_commands = None;
    // It rendered at full speed, the speed it read...
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 2048);
    // ...and that is the speed the next callback counts the age of an event at: 10 ms is 480
    // frames at full speed, though half speed is in force by then.
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(10_000);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| e.at).collect::<Vec<_>>(), [2048 - 480]);
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 2048 + 512, "half speed from the callback after");
}

#[test]
fn what_was_played_before_record_stays_out_of_the_take_when_it_is_taken_in_after_the_start_command() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The callback has read the MIDI queue. A key goes down, then Record: the callback reads
    // the start command now, and takes the key in only with its next run, while recording.
    let (f, tx2) = (Arc::clone(&feed), tx.clone());
    let mut once = true;
    st.before_commands = Some(Box::new(move || {
        if std::mem::take(&mut once) {
            f.set_clock(1_000);
            f.receive(0, &[0x90, 60, 100]);
            f.set_clock(2_000);
            f.begin_pass();
            let _ = tx2.send(Cmd::Recording(true, 0));
        }
    }));
    st.fill(&mut out, 2);
    feed.set_clock(3_000);
    feed.receive(0, &[0x90, 62, 100]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0x90, 62)], "only the key from after Record");
}

#[test]
fn the_stop_cutoff_holds_before_the_stop_command_arrives() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The pass is ended; the command that says so has not reached the audio thread when it
    // takes in a key played after that.
    feed.set_clock(1_000);
    let pass = feed.end_pass();
    feed.set_clock(2_000);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert!(rec.is_empty() && !feed.captured(pass), "{rec:?}");
    // Once the pass is confirmed, the cutoff is gone: the next pass records.
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    tx.send(Cmd::Recording(true, 0)).unwrap();
    st.fill(&mut out, 2);
    feed.set_clock(3_000);
    feed.receive(0, &[0x90, 62, 100]);
    st.fill(&mut out, 2);
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| e.data1).collect::<Vec<_>>(), [62]);
}

#[test]
fn a_close_met_through_the_mark_of_an_earlier_overflow_is_not_a_second_loss_when_its_flag_comes() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    heard(&mut st, 1);
    // Port 0 overflows, plays on (the mark of the overflow goes into the queue), and is closed.
    feed.set_clock(1_000);
    for _ in 0..midi::INCOMING {
        feed.receive(1, &[0xB0, 1, 0]);
    }
    feed.receive(0, &[0x80, 60, 0]);
    assert_eq!(std::iter::from_fn(|| feed.next()).take(midi::INCOMING - 8).count(), midi::INCOMING - 8);
    feed.set_clock(2_000);
    feed.receive(0, &[0x90, 64, 100]);
    feed.set_clock(3_000);
    feed.port_lost(0);
    heard(&mut st, 1);
    // The flag of the close reaches the audio thread a callback late (it was raised while the
    // queue was being read). By then a new connection of the port plays a key.
    feed.put_back_lost(soundcraft_mix::midi_port_bit(0));
    feed.set_clock(4_000);
    feed.receive(0, &[0x90, 67, 100]);
    assert!(heard(&mut st, 60), "the key of the new connection is not ended by the old close");
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let lost = midi::RecordedMidi::LOST;
    let port0: Vec<(u8, u8)> = rec.iter().filter(|e| e.port == 0).map(|e| (e.status, e.data1)).collect();
    assert_eq!(port0, [(lost, 0), (0x90, 64), (lost, 0), (0x90, 67)], "one mark for the overflow, one for the close");
}

#[test]
fn two_overflows_of_one_port_in_one_callback_each_keep_their_mark() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    heard(&mut st, 1);
    let drain = |left: usize| {
        let take = midi::INCOMING - left;
        assert_eq!(std::iter::from_fn(|| feed.next()).take(take).count(), take);
    };
    // Port 1 fills the queue and a release of port 0 does not fit. The audio thread is part of
    // the way through the queue (500 events are left) when port 0 plays a new key: the mark of
    // the overflow goes in ahead of it.
    feed.set_clock(1_000);
    for _ in 0..midi::INCOMING {
        feed.receive(1, &[0xB0, 1, 0]);
    }
    feed.receive(0, &[0x80, 60, 0]);
    drain(500);
    feed.set_clock(2_000);
    feed.receive(0, &[0x90, 64, 100]);
    // The queue fills again, and the release of that key does not fit either. The audio thread
    // reads on a little (it has not reached the first mark), and the next message puts the
    // second mark in: both marks are in the queue of one callback.
    feed.set_clock(3_000);
    for _ in 0..midi::INCOMING - 502 {
        feed.receive(1, &[0xB0, 1, 0]);
    }
    feed.receive(0, &[0x80, 64, 0]);
    assert_eq!(feed.dropped(), 2);
    for _ in 0..100 {
        feed.next();
    }
    feed.set_clock(4_000);
    feed.receive(1, &[0xB0, 1, 0]);
    feed.set_clock(5_000);
    heard(&mut st, 1);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let lost = midi::RecordedMidi::LOST;
    let port0: Vec<(u8, u8)> = rec.iter().filter(|e| e.port == 0).map(|e| (e.status, e.data1)).collect();
    assert_eq!(port0, [(lost, 0), (0x90, 64), (lost, 0)], "both marks, and the key between them ends at the second");
}

#[test]
fn what_is_played_as_playback_runs_to_its_end_is_in_the_take_and_what_follows_is_not() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1_000);
    // Playback ends by itself at 1536, in the second callback.
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: Some(1536), looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // A key goes down after the second callback has read the MIDI queue, before playback
    // reaches the end in it.
    let f = Arc::clone(&feed);
    let mut once = true;
    st.before_commands = Some(Box::new(move || {
        if std::mem::take(&mut once) {
            f.receive(0, &[0x90, 60, 100]);
        }
    }));
    st.fill(&mut out, 2);
    assert!(!st.shared.playing.load(Ordering::Relaxed), "playback has run out");
    // Another key after that, before the UI has noticed and ended the pass.
    feed.set_clock(2_000);
    feed.receive(0, &[0x90, 62, 100]);
    st.fill(&mut out, 2);
    let pass = feed.end_pass();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0x90, 60)], "the key from before the end, not the one after");
    // It was played as playback ran out, and that is where it is: the time the audio thread
    // stood still after that does not move it back.
    assert_eq!(rec[0].at, 1535);
}

#[test]
fn a_pass_begun_while_the_queue_is_being_read_records_from_when_it_began() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The callback has seen that no pass is begun. Before it takes the queue in, a key goes
    // down, Record is pressed, and another key goes down.
    let (f, tx2) = (Arc::clone(&feed), tx.clone());
    let mut once = true;
    st.before_capture = Some(Box::new(move || {
        if std::mem::take(&mut once) {
            f.set_clock(1_000);
            f.receive(0, &[0x90, 60, 100]);
            f.set_clock(2_000);
            f.begin_pass();
            let _ = tx2.send(Cmd::Recording(true, 0));
            f.set_clock(3_000);
            f.receive(0, &[0x90, 62, 100]);
        }
    }));
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0x90, 62)], "the key from after Record, not the one before");
}

#[test]
fn an_overflow_before_stop_whose_mark_never_came_is_in_the_take_though_an_older_mark_shows_a_later_close() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    heard(&mut st, 1);
    // Port 0 overflows, and plays a key while the audio thread is part of the way through the
    // queue: the mark of that overflow is in the queue, ahead of the key.
    feed.set_clock(1_000);
    for _ in 0..midi::INCOMING {
        feed.receive(1, &[0xB0, 1, 0]);
    }
    feed.receive(0, &[0x80, 60, 0]);
    assert_eq!(std::iter::from_fn(|| feed.next()).take(midi::INCOMING - 500).count(), midi::INCOMING - 500);
    feed.set_clock(2_000);
    feed.receive(0, &[0x90, 64, 100]);
    // The queue fills again and the key's release is dropped. Nothing more arrives, so that
    // overflow has no mark in the queue. Stop; and then the port is closed.
    feed.set_clock(3_000);
    for _ in 0..midi::INCOMING - 502 {
        feed.receive(1, &[0xB0, 1, 0]);
    }
    feed.receive(0, &[0x80, 64, 0]);
    feed.set_clock(3_500);
    let pass = feed.end_pass();
    feed.set_clock(4_000);
    feed.port_lost(0);
    tx.send(Cmd::Recording(false, pass)).unwrap();
    heard(&mut st, 1);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let lost = midi::RecordedMidi::LOST;
    let port0: Vec<(u8, u8)> = rec.iter().filter(|e| e.port == 0).map(|e| (e.status, e.data1)).collect();
    assert_eq!(port0, [(lost, 0), (0x90, 64), (lost, 0)], "the key whose release was dropped has its end");
}

#[test]
fn a_loss_in_a_pass_begun_while_the_queue_is_being_read_is_written_into_the_take() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The callback has seen that no pass is begun. Before it takes the queue in: a port is
    // lost (not part of the pass), Record, a key goes down, and its port is lost.
    let (f, tx2) = (Arc::clone(&feed), tx.clone());
    let mut once = true;
    st.before_capture = Some(Box::new(move || {
        if std::mem::take(&mut once) {
            f.set_clock(1_000);
            f.port_lost(1);
            f.set_clock(2_000);
            f.begin_pass();
            let _ = tx2.send(Cmd::Recording(true, 0));
            f.set_clock(3_000);
            f.receive(0, &[0x90, 62, 100]);
            f.set_clock(4_000);
            f.port_lost(0);
        }
    }));
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let lost = midi::RecordedMidi::LOST;
    assert_eq!(
        rec.iter().map(|e| (e.port, e.status, e.data1)).collect::<Vec<_>>(),
        [(0, 0x90, 62), (0, lost, 0)],
        "the key ends where its port went"
    );
}

#[test]
fn a_pass_started_and_ended_by_the_commands_of_one_callback_keeps_what_was_played_in_it() {
    let (mut st, tx, feed, ..) = keyboard_session();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // Record while playing. After the callback has read the MIDI queue, a key goes down and
    // recording is ended: both commands are read by this one callback.
    feed.set_clock(1_000);
    feed.begin_pass();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    let ended = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (f, tx2, e) = (Arc::clone(&feed), tx.clone(), Arc::clone(&ended));
    st.before_commands = Some(Box::new(move || {
        if e.load(Ordering::Relaxed) == 0 {
            f.set_clock(2_000);
            f.receive(0, &[0x90, 60, 100]);
            f.set_clock(3_000);
            let pass = f.end_pass();
            e.store(pass, Ordering::Relaxed);
            let _ = tx2.send(Cmd::Recording(false, pass));
        }
    }));
    st.fill(&mut out, 2);
    let pass = ended.load(Ordering::Relaxed);
    assert!(pass != 0 && feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0x90, 60)]);
    // The next callback is outside any pass.
    st.before_commands = None;
    feed.set_clock(4_000);
    feed.receive(0, &[0x90, 62, 100]);
    st.fill(&mut out, 2);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert!(rec.is_empty(), "{rec:?}");
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn audio_rendered_before_an_edit_keeps_its_session_generation_until_it_was_played() {
    use crate::sync_clock::{DeviceTiming, Publisher, View};
    use std::time::{Duration, Instant};
    let device = 44_100.0;
    // The second time the frames that wait outlast the callback after the edit.
    for chunks in [&[600][..], &[4, 596][..]] {
        let (_, mut state, tx, track) = spike_session(0);
        // Another rate than the session's: the filter reads ahead, so frames wait between callbacks.
        state.device_rate = device;
        let mut side = Side::new(48_000.0, channel().1);
        let source = Arc::clone(&state.session);
        let view = View::default();
        tx.send(Cmd::Clock(Some(Publisher::new(view.clone(), Arc::default())))).unwrap();
        side.revision = 1;
        side.publish_session(&tx, source.clone(), &StateGenerations::new(), None, &mut |_, read| read());
        let start = Instant::now();
        let timing = |frame: usize| DeviceTiming::new(start, Some(Duration::ZERO), frame);
        state.device_timing = Some(timing(0));
        state.fill(&mut vec![0.; 1200], 2);
        let mut next = (*source).clone();
        next.track_mut(track).unwrap().playlist_mut().unwrap().clips.clear();
        side.revision = 2;
        side.publish_session(&tx, Arc::new(next), &StateGenerations::new(), None, &mut |_, read| read());
        let mut audio = vec![0.; 1200];
        let mut done = 0;
        for &frames in chunks {
            state.device_timing = Some(timing(600 + done));
            state.fill(&mut audio[done * 2..(done + frames) * 2], 2);
            done += frames;
        }
        let left: Vec<f32> = audio.iter().step_by(2).copied().collect();
        // Where the deleted clip stops sounding, halfway down the filter's slope.
        let stops = left.iter().position(|x| x.abs() < left[0].abs() / 2.0).unwrap();
        assert!(stops > 4, "{stops}");
        let timeline = view.lock().unwrap();
        let generation = |frame: usize| timeline.read(timing(600 + frame).heard_instant(device, 0), true, 0).0.unwrap().generation;
        assert_eq!((generation(0), generation(599)), (1, 2));
        let switch = (0..600).find(|f| generation(*f) == 2).unwrap();
        assert!(switch.abs_diff(stops) <= 1, "the clip stops at {stops}, the session changes at {switch}");
    }
}

/// A 44.1 kHz device playing a 48 kHz session has frames that wait between callbacks, and renders past
/// the loop end before the playhead gets there.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn a_loop_plays_its_first_note_to_a_midi_output_once_a_round_at_another_device_rate() {
    use crate::sync_clock::{DeviceTiming, Publisher, View};
    use soundcraft_model::{ChannelFormat, Clip, MidiOutput, TrackKind};
    use std::time::{Duration, Instant};
    let device = 44_100.0;
    // A round that is no whole number of device frames.
    let round = 24_001;
    let mut s = Session::new("t", soundcraft_time::SampleRate::HZ_48000);
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 96 };
    let seq = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "m", 0, 480_000, seq));
    MidiOutput::store(&mut s.edit, t, Some(MidiOutput { device: "DIN", channel: 0 }));
    let (tx, rx) = channel();
    let mut state = AudioState::new(rx, test_shared(), Arc::new(s.clone()), device, channel().0);
    let view = View::default();
    tx.send(Cmd::Clock(Some(Publisher::new(view.clone(), Arc::default())))).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, round)) }).unwrap();
    let start = Instant::now();
    let (frames, callbacks) = (256, 700);
    for k in 0..callbacks {
        state.device_timing = Some(DeviceTiming::new(start, Some(Duration::ZERO), k * frames));
        state.fill(&mut vec![0.0; 2 * frames], 2);
    }
    let timeline = view.lock().unwrap();
    let played = |now: Instant| timeline.read(now, true, 0).0.unwrap();
    for k in 0..callbacks {
        // Just inside the callback, clear of the rounding of `Instant`.
        let at = Duration::from_secs_f64(((k * frames) as f64 + 0.5) / device);
        let expected = (at.as_secs_f64() * 48_000.0).rem_euclid(round as f64);
        let block = played(start + at);
        let sample = block.sample_heard_at(start + at);
        assert!((sample - expected).abs() < 0.01, "callback {k}: at {sample} instead of {expected}");
    }
    let mut encoder = crate::track_midi::TrackMidi::boxed("DIN");
    let mut struck = Vec::new();
    let total = Duration::from_secs_f64((callbacks * frames) as f64 / device);
    let mut at = Duration::ZERO;
    while at < total {
        encoder.update(played(start + at), start + at, &s, &mut |due, m| {
            if m[0] & 0xf0 == 0x90 && m[2] > 0 {
                struck.push(due.saturating_duration_since(start));
            }
        });
        at += Duration::from_micros(250);
    }
    let rounds = (total.as_secs_f64() * 48_000.0 / round as f64).ceil() as usize;
    assert_eq!(struck.len(), rounds, "{struck:?}");
    for (k, due) in struck.iter().enumerate() {
        let expected = (k as i64 * round) as f64 / 48_000.0;
        assert!((due.as_secs_f64() - expected).abs() < 0.001, "round {k}: {due:?} instead of {expected}");
    }
}

/// The whole callback at work: a keyboard and an input being recorded over a loop, meters read by
/// the UI or held by it, the transport, a fader and the speed moved, and device buffers of
/// several sizes. Once each has happened, the callback's buffers stay where they are.
#[test]
fn the_callback_keeps_its_buffers_where_they_are() {
    use soundcraft_model::{ChannelFormat, Route, TrackKind};
    let (mut st, tx, feed, mut s, _) = keyboard_session();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mixer = &mut s.track_mut(t).unwrap().mixer;
    mixer.input = Route::Hardware("In 1".into());
    mixer.input_monitor = true;
    let ring = record::InputRing::new(1, 48_000);
    tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
    let shared = Arc::clone(&st.shared);
    let (mut ui, mut rec) = (MeterSnapshot::default(), Vec::new());
    let mut out = vec![0.0f32; 4096];
    let mut round = |st: &mut AudioState, n: u8| {
        s.track_mut(t).unwrap().mixer.volume_db = -f32::from(n);
        tx.send(Cmd::Session(Arc::new(s.clone()), Vec::new(), None)).unwrap();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 3000)) }).unwrap();
        for len in [1024, 4096, 128, 666] {
            for key in 0..40 {
                feed.receive(0, &[0x90, 40 + key, 100]);
                feed.receive(0, &[0x80, 40 + key, 0]);
            }
            ring.push(&[0.5; 2048]);
            st.fill(&mut out[..len], 2);
            let held = shared.meters.lock().unwrap();
            ring.push(&[0.5; 2048]);
            st.fill(&mut out[..len], 2);
            drop(held);
            shared.speed.store(500, Ordering::Relaxed);
            ring.push(&[0.5; 2048]);
            st.fill(&mut out[..len], 2);
            shared.speed.store(1000, Ordering::Relaxed);
            take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui);
            feed.take_recorded(&mut rec);
        }
        tx.send(Cmd::Locate(500)).unwrap();
        tx.send(Cmd::Stop).unwrap();
        tx.send(Cmd::Recording(false, 0)).unwrap();
        st.fill(&mut out, 2);
        st.places()
    };
    round(&mut st, 0);
    let before = round(&mut st, 1);
    for n in 2..20 {
        assert_eq!(round(&mut st, n), before, "round {n}");
    }
    assert!(!rec.is_empty(), "the keyboard was recorded");
    assert!(ui.tracks.get(&t).is_some_and(|m| m.peaks.iter().any(|p| *p > 0.0)), "the input was heard");
}

#[test]
fn wait_for_note_puts_the_first_event_at_the_start_and_keeps_what_follows_in_its_place() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    let mut ports = [0u64; 16];
    ports[0] = u64::MAX;
    feed.wait_for_event(ports, 1 << (0x9 & 7));
    // Stopped and waiting: a key, and another 10 ms later, both before the UI starts the pass.
    feed.set_clock(1_000);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    feed.set_clock(11_000);
    feed.receive(0, &[0x90, 64, 100]);
    st.fill(&mut out, 2);
    let at = feed.waited_event().unwrap();
    assert_eq!(at, 1_000);
    // The UI starts the pass 20 ms after the first key, and stops waiting before the audio
    // thread reads the command; a key arrives meanwhile.
    feed.set_clock(21_000);
    feed.begin_pass_on_event(at);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::PlayFromEvent { id: 0, from: 48_000, end: None, looped: None, at }).unwrap();
    feed.stop_waiting();
    feed.receive(0, &[0x90, 67, 100]);
    st.fill(&mut out, 2);
    assert_eq!(st.shared.event_start.load(Ordering::Relaxed), 960, "the playhead started 20 ms past the start point");
    feed.set_clock(31_000);
    feed.receive(0, &[0x80, 60, 0]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let got: Vec<(u8, u8, i64)> = rec.iter().map(|e| (e.status, e.data1, e.at)).collect();
    assert_eq!(got.iter().map(|e| (e.0, e.1)).collect::<Vec<_>>(), [(0x90, 60), (0x90, 64), (0x90, 67), (0x80, 60)], "{got:?}");
    assert_eq!(got[0].2, 48_000, "the key that started the pass is at its start");
    assert_eq!(got[1].2, 48_000 + 480, "10 ms later");
    // It arrived as the pass started: at the playhead, the last place before it.
    assert!((48_000 + 959..=48_000 + 960).contains(&got[2].2), "20 ms later: {got:?}");
    assert!(got[3].2 > got[2].2, "and on from there: {got:?}");
}

/// Retrospective Record keeps what is played while the transport runs without recording. While
/// it waits for a note the transport stands still: nothing played then is kept for it, nor the
/// event that starts the pass, which is the take's. The Play that the event starts leaves its
/// number in that queue, as every Play does.
#[test]
fn wait_for_note_keeps_nothing_for_retrospective_record_and_marks_its_play() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    let mut ports = [0u64; 16];
    ports[0] = u64::MAX;
    feed.wait_for_event(ports, 1 << (0x9 & 7));
    feed.set_clock(500);
    feed.receive(0, &[0xB0, 1, 64]);
    feed.set_clock(1_000);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let at = feed.waited_event().unwrap();
    feed.set_clock(5_000);
    feed.begin_pass_on_event(at);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::PlayFromEvent { id: 7, from: 48_000, end: None, looped: None, at }).unwrap();
    feed.stop_waiting();
    st.fill(&mut out, 2);
    feed.set_clock(9_000);
    feed.receive(0, &[0x80, 60, 0]);
    st.fill(&mut out, 2);
    let mut retro = Vec::new();
    assert_eq!(feed.take_retro(&mut retro), 0);
    assert_eq!(retro.iter().map(|e| e.play()).collect::<Vec<_>>(), [Some(7)], "only the mark of the Play: {retro:?}");
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.data1)).collect::<Vec<_>>(), [(0x90, 60), (0x80, 60)], "the take has the key and its release");
}

/// The pass that a note starts is a playback of its own: it starts the counts of a Play afresh
/// (the loop rounds, where it started), not going on with those of the playback before it, which
/// Retrospective Record would place what is played after a punch-out by.
#[test]
fn a_pass_that_a_note_starts_counts_its_rounds_from_its_own_start() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    tx.send(Cmd::Play { id: 1, from: 0, end: None, looped: Some(soundcraft_time::Range::new(0, 9_600)) }).unwrap();
    for _ in 0..24 {
        st.fill(&mut out, 2);
    }
    let (_, _, laps, _) = st.play_counts();
    assert!(laps >= 2, "the loop went round: {laps}");
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    let mut ports = [0u64; 16];
    ports[0] = u64::MAX;
    feed.wait_for_event(ports, 1 << (0x9 & 7));
    feed.set_clock(1_000);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let at = feed.waited_event().unwrap();
    feed.begin_pass_on_event(at);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::PlayFromEvent { id: 2, from: 48_000, end: None, looped: None, at }).unwrap();
    feed.stop_waiting();
    st.fill(&mut out, 2);
    let (wrapped, started, laps, retro_lap) = st.play_counts();
    assert_eq!((wrapped, started.1, laps, retro_lap), (false, 0, 0, 0));
    assert_eq!(started.0, 48_000, "from its start point");
}

/// The UI turns recording on and starts the transport with two commands, and a callback can run
/// between them. What arrives meanwhile (the rest of a chord, the first key's release) is still
/// held for the pass and written at its place after the first key: nothing is lost.
#[test]
fn wait_for_note_keeps_what_arrives_between_the_record_and_start_commands() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    let mut ports = [0u64; 16];
    ports[0] = u64::MAX;
    feed.wait_for_event(ports, 1 << (0x9 & 7));
    feed.set_clock(1_000);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let at = feed.waited_event().unwrap();
    // The UI begins the pass and turns recording on; a callback reads that alone.
    feed.set_clock(5_000);
    feed.begin_pass_on_event(at);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    st.fill(&mut out, 2);
    // Then it stops waiting, a second key goes down and the first comes up, and only then is the
    // start command read.
    feed.stop_waiting();
    feed.set_clock(6_000);
    feed.receive(0, &[0x90, 64, 100]);
    feed.set_clock(7_000);
    feed.receive(0, &[0x80, 60, 0]);
    tx.send(Cmd::PlayFromEvent { id: 0, from: 48_000, end: None, looped: None, at }).unwrap();
    feed.set_clock(8_000);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let got: Vec<(u8, u8, i64)> = rec.iter().map(|e| (e.status, e.data1, e.at)).collect();
    assert_eq!(got, [(0x90, 60, 48_000), (0x90, 64, 48_000 + 240), (0x80, 60, 48_000 + 288)], "5 ms and 6 ms after the first key");
}

/// The key that starts the pass is played live like any other: it sounds until it is let go,
/// also once the pass has started.
#[test]
fn the_key_that_starts_the_pass_keeps_sounding() {
    for start in [false, true] {
        let (mut st, tx, feed, ..) = keyboard_session();
        let mut out = vec![0.0f32; 2048];
        // The audio thread has the feed.
        st.fill(&mut out, 2);
        let mut ports = [0u64; 16];
        ports[0] = u64::MAX;
        feed.wait_for_event(ports, 1 << (0x9 & 7));
        feed.set_clock(1_000);
        feed.receive(0, &[0x90, 60, 100]);
        assert!(heard(&mut st, 4), "the key sounds while the transport is stopped");
        feed.set_clock(21_000);
        if start {
            let at = feed.waited_event().unwrap();
            feed.begin_pass_on_event(at);
            tx.send(Cmd::Recording(true, 0)).unwrap();
            tx.send(Cmd::PlayFromEvent { id: 0, from: 48_000, end: None, looped: None, at }).unwrap();
            feed.stop_waiting();
        }
        st.fill(&mut out, 2);
        // Still down 20 ms to 100 ms later.
        assert!(heard(&mut st, 4), "the key is still down, pass started: {start}");
    }
}

/// With an output latency, the first live events after a pass that a note started land after
/// what was held for it, also when the callback that reads them runs late. The playhead starts
/// the output latency further on, so what the player hears lines up with the note, and the live
/// events (placed where they were heard) count from the note as the held ones do.
#[test]
fn wait_for_note_places_the_first_live_events_after_the_held_ones_with_an_output_latency() {
    for late in [0i64, 5_000] {
        let (mut st, tx, feed, ..) = keyboard_session();
        // 5 ms: 240 frames at 48 kHz.
        st.shared.output_latency.observe(Some(std::time::Duration::from_millis(5)), 256, 48_000);
        let mut out = vec![0.0f32; 2048];
        let mut ports = [0u64; 16];
        ports[0] = u64::MAX;
        st.fill(&mut out, 2); // the audio thread has the feed
        feed.wait_for_event(ports, 1 << (0x9 & 7));
        feed.set_clock(1_000);
        feed.receive(0, &[0x90, 60, 100]);
        st.fill(&mut out, 2);
        // Held: a key just before the UI starts the pass, 19.9 ms after the first.
        feed.set_clock(20_900);
        feed.receive(0, &[0x90, 64, 100]);
        st.fill(&mut out, 2);
        let at = feed.waited_event().unwrap();
        feed.set_clock(21_000);
        feed.begin_pass_on_event(at);
        tx.send(Cmd::Recording(true, 0)).unwrap();
        tx.send(Cmd::PlayFromEvent { id: 0, from: 48_000, end: None, looped: None, at }).unwrap();
        feed.stop_waiting();
        st.fill(&mut out, 2);
        assert_eq!(st.shared.event_start.load(Ordering::Relaxed), 960 + 240, "20 ms after the note, plus the output latency");
        // Live: a key 0.1 ms after the start, read by the next callback (1024 frames later, and
        // `late` µs more).
        feed.set_clock(21_100);
        feed.receive(0, &[0x90, 67, 100]);
        feed.set_clock(21_000 + 21_333 + late);
        st.fill(&mut out, 2);
        let mut rec = Vec::new();
        feed.take_recorded(&mut rec);
        let got: Vec<(u8, i64)> = rec.iter().map(|e| (e.data1, e.at)).collect();
        assert_eq!(got.iter().map(|e| e.0).collect::<Vec<_>>(), [60, 64, 67], "late {late}: {got:?}");
        assert_eq!(got[0].1, 48_000, "late {late}: the note that started the pass is at its start");
        assert_eq!(got[1].1, 48_000 + 955, "late {late}: 19.9 ms later");
        assert!(got[2].1 >= got[1].1, "late {late}: the live key is not before the held one: {got:?}");
        if late == 0 {
            // 20.1 ms after the note, to within a frame.
            assert!((48_000 + 964..=48_000 + 966).contains(&got[2].1), "{got:?}");
        }
    }
}

/// Waiting, then started: the take of the held events, at 48 000 from the first.
fn start_waited_pass(st: &mut AudioState, tx: &queue::Sender<Cmd>, feed: &midi::MidiFeed) -> Vec<midi::RecordedMidi> {
    let mut out = vec![0.0f32; 2048];
    let at = feed.waited_event().unwrap();
    feed.set_clock(21_000);
    feed.begin_pass_on_event(at);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::PlayFromEvent { id: 0, from: 48_000, end: None, looped: None, at }).unwrap();
    feed.stop_waiting();
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    rec
}

/// More events while waiting than the audio thread holds for the pass: the take says that
/// input was lost after what it held (the key's release may be among it), as for a full queue.
/// The held room is that of the queue to the UI ([`callback::MIDI_HELD`]), so what it held fills
/// that queue: the mark that does not fit is counted, and goes in ahead of the next event.
#[test]
fn wait_for_note_marks_a_loss_when_more_comes_than_it_holds() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    let mut ports = [0u64; 16];
    ports[0] = u64::MAX;
    st.fill(&mut out, 2); // the audio thread has the feed (it reads the queue from the next callback)
    feed.wait_for_event(ports, 1 << (0x9 & 7));
    feed.set_clock(1_000);
    feed.receive(0, &[0x90, 60, 100]);
    // In batches the incoming queue takes, so it is the held room that runs out.
    for i in 0..callback::MIDI_HELD as i64 {
        feed.set_clock(1_001 + i);
        feed.receive(0, &[0xB0, 1, 20]);
        if i % 1000 == 999 {
            st.fill(&mut out, 2);
        }
    }
    feed.set_clock(20_000);
    feed.receive(0, &[0x80, 60, 0]);
    st.fill(&mut out, 2);
    assert_eq!(feed.dropped(), 0, "the incoming queue never overflowed");
    let mut rec = start_waited_pass(&mut st, &tx, &feed);
    assert_eq!((rec[0].status, rec[0].data1, rec[0].at), (0x90, 60, 48_000));
    assert_eq!(rec.len(), callback::MIDI_HELD, "all it held, and nothing more");
    assert!(rec.iter().all(|e| !e.is_lost() && e.status != 0x80), "the release did not fit");
    assert_eq!(feed.take_recorded_lost(), 1, "the loss after it is counted");
    let held_last = rec[rec.len() - 1].at;
    feed.set_clock(22_000);
    feed.receive(0, &[0x90, 62, 100]);
    st.fill(&mut out, 2);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert!(rec[0].is_lost() && rec[0].at >= held_last, "the mark, after what it held: {:?}", &rec[..rec.len().min(2)]);
    assert_eq!((rec[1].status, rec[1].data1), (0x90, 62));
}

/// A burst right after the waited key, read over several callbacks before the pass starts (the
/// UI starts it a frame later): all of it is in the take, the key's release too, as in a pass
/// started with Play.
#[test]
fn wait_for_note_keeps_a_burst_that_spans_callbacks_before_the_pass_starts() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    let mut ports = [0u64; 16];
    ports[0] = u64::MAX;
    st.fill(&mut out, 2); // the audio thread has the feed (it reads the queue from the next callback)
    feed.wait_for_event(ports, 1 << (0x9 & 7));
    feed.set_clock(1_000);
    feed.receive(0, &[0x90, 60, 100]);
    for i in 0..2000i64 {
        feed.set_clock(1_001 + i * 10);
        feed.receive(0, &[0xB0, 1, (i & 0x7F) as u8]);
        if i % 500 == 499 {
            st.fill(&mut out, 2);
        }
    }
    feed.set_clock(20_100);
    feed.receive(0, &[0x80, 60, 0]);
    st.fill(&mut out, 2);
    let rec = start_waited_pass(&mut st, &tx, &feed);
    assert_eq!(feed.dropped(), 0, "the queue never overflowed");
    let lost: Vec<_> = rec.iter().filter(|e| e.is_lost()).collect();
    assert!(lost.is_empty(), "nothing was lost: {lost:?}");
    assert_eq!((rec[0].status, rec[0].data1, rec[0].at), (0x90, 60, 48_000));
    let cc: Vec<u8> = rec.iter().filter(|e| e.status == 0xB0).map(|e| e.data2).collect();
    assert_eq!(cc.len(), 2000, "every controller");
    assert!(cc.iter().enumerate().all(|(i, v)| usize::from(*v) == i & 0x7F), "in order");
    let off = rec.iter().find(|e| e.status == 0x80 && e.data1 == 60).expect("the key's release");
    assert_eq!(off.at, 48_000 + 916, "where it was released: 19.1 ms after the key");
}

/// A port that loses its input while waiting (its queue overflowed, or it was closed): the take
/// says so at the place of the loss.
#[test]
fn wait_for_note_keeps_a_loss_while_waiting_in_the_take() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    let mut ports = [0u64; 16];
    ports[0] = u64::MAX;
    feed.wait_for_event(ports, 1 << (0x9 & 7));
    feed.set_clock(1_000);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    feed.set_clock(11_000);
    feed.port_lost(0);
    st.fill(&mut out, 2);
    let rec = start_waited_pass(&mut st, &tx, &feed);
    let got: Vec<(u8, i64)> = rec.iter().map(|e| (e.status, e.at)).collect();
    assert_eq!(got, [(0x90, 48_000), (midi::RecordedMidi::LOST, 48_000 + 480)], "the loss 10 ms after the key");
}

/// Waiting, the callback has begun to read the queue when the key that starts the pass comes,
/// and the queue overflows right after it: the loss is held for the pass with the key, at its
/// place, though nothing was waited for yet when the callback began.
#[test]
fn wait_for_note_keeps_a_loss_that_follows_the_key_read_in_the_same_callback() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    let mut ports = [0u64; 16];
    ports[0] = u64::MAX;
    feed.wait_for_event(ports, 1 << (0x9 & 7));
    // The audio thread has the feed.
    st.fill(&mut out, 2);
    // Controllers do not start the pass: the queue is all but full before the key.
    feed.set_clock(500);
    for _ in 0..midi::INCOMING - 1 {
        feed.receive(0, &[0xB0, 1, 20]);
    }
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (f, n) = (Arc::clone(&feed), Arc::clone(&reads));
    feed.while_read(Some(Box::new(move || match n.fetch_add(1, Ordering::Relaxed) {
        0 => {
            // The key takes the last place; what comes 100 us later is dropped.
            f.set_clock(1_000);
            f.receive(0, &[0x90, 60, 100]);
            f.set_clock(1_100);
            f.receive(0, &[0xB0, 1, 30]);
        }
        2 => {
            // There is room again: the mark of the loss goes in, then the controller.
            f.set_clock(1_200);
            f.receive(0, &[0xB0, 1, 40]);
        }
        _ => {}
    })));
    st.fill(&mut out, 2);
    feed.while_read(None);
    assert_eq!(feed.waited_event(), Some(1_000));
    // The port's flag for that loss, read by the next callback, is the same loss.
    feed.set_clock(2_000);
    st.fill(&mut out, 2);
    let rec = start_waited_pass(&mut st, &tx, &feed);
    let got: Vec<(u8, u8, i64)> = rec.iter().map(|e| (e.status, e.data1, e.at)).collect();
    assert_eq!(
        got,
        [(0x90, 60, 48_000), (midi::RecordedMidi::LOST, 0, 48_000 + 4), (0xB0, 1, 48_000 + 9)],
        "the key, the loss 100 us after it, then what fitted again"
    );
}

#[test]
fn events_before_the_one_wait_for_note_waited_for_or_after_a_plain_play_are_not_held() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    let mut ports = [0u64; 16];
    ports[0] = u64::MAX;
    feed.wait_for_event(ports, 1 << (0x9 & 7));
    feed.set_clock(1_000);
    // A release of a key pressed before does not start it, and is not in the take.
    feed.receive(0, &[0x80, 59, 0]);
    st.fill(&mut out, 2);
    feed.set_clock(2_000);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    // Stop while waiting: the held key goes, and a later plain pass does not get it.
    feed.stop_waiting();
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    feed.set_clock(3_000);
    feed.begin_pass();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert!(rec.is_empty(), "{rec:?}");
}

#[test]
fn the_output_latency_is_the_last_plausible_report_of_the_stream() {
    let latency = latency::ReportedLatency::default();
    assert_eq!(latency.get(), None, "nothing reported yet: recorded MIDI is not shifted");
    latency.observe(None, 480, 48_000);
    latency.observe(Some(std::time::Duration::from_secs(2)), 480, 48_000);
    assert_eq!(latency.get(), None, "a missing or implausible report is not a measurement");
    latency.observe(Some(std::time::Duration::from_micros(2_687)), 480, 48_000);
    latency.observe(None, 480, 48_000);
    latency.observe(Some(std::time::Duration::from_secs(5)), 480, 48_000);
    assert_eq!(latency.get(), Some(std::time::Duration::from_micros(2_687)), "the last valid report stays");
    latency.observe(Some(std::time::Duration::ZERO), 480, 48_000);
    assert_eq!(latency.get(), Some(std::time::Duration::ZERO), "zero is a report");
}

/// What cpal 0.18 reports as WASAPI's output latency (#1893, TASCAM Model 12, shared mode, 480-frame
/// period): 2250 to 2650 frames at 48 kHz, a different figure each launch and each buffer asked for.
fn wasapi_like_reports() -> impl Iterator<Item = Option<std::time::Duration>> {
    [2_310u64, 2_655, 2_250, 2_620, 2_380, 2_480].into_iter().map(|frames| Some(std::time::Duration::from_micros(frames * 1_000_000 / 48_000)))
}

#[test]
fn a_wasapi_output_report_is_not_taken_as_the_output_latency() {
    // cpal's WASAPI playback time is the frames written less the device position, which is
    // already the sample at the speakers, plus the stream latency again: not the time to when a
    // frame is heard, and not the same from one launch to the next.
    let latency = latency::ReportedLatency::default();
    for report in wasapi_like_reports() {
        latency.observe(latency::report_of(Some("WASAPI"), report), 480, 48_000);
    }
    assert_eq!(latency.get(), None, "WASAPI's report is not a measurement: shown as not reported, and MIDI is not shifted");
    // A stream whose audio system is not known is not shifted either.
    latency.observe(latency::report_of(None, Some(std::time::Duration::from_millis(10))), 480, 48_000);
    assert_eq!(latency.get(), None);
    // Core Audio and ASIO report the time to the speakers (the driver's own figures).
    for host in ["CoreAudio", "ASIO"] {
        let latency = latency::ReportedLatency::default();
        latency.observe(latency::report_of(Some(host), Some(std::time::Duration::from_micros(2_687))), 480, 48_000);
        assert_eq!(latency.get(), Some(std::time::Duration::from_micros(2_687)), "{host}");
    }
}

#[test]
fn on_wasapi_recorded_midi_stays_where_it_was_rendered() {
    // The rendered position less the event's age, as before #1893: the report changes nothing.
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1_000);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    let mut reports = wasapi_like_reports();
    st.shared.output_latency.observe(latency::report_of(Some("WASAPI"), reports.next().flatten()), 480, 48_000);
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(3_000);
    st.shared.output_latency.observe(latency::report_of(Some("WASAPI"), reports.next().flatten()), 480, 48_000);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| e.at).collect::<Vec<_>>(), [49_024 - 96]);
}

/// [`keyboard_session`] whose output stream has reported `frames` of output latency at 48 kHz
/// (from a callback to when its first frame is heard), with the feed's clock standing at 1 ms.
fn latent_keyboard_session(frames: u64) -> (AudioState, Sender<Cmd>, Arc<midi::MidiFeed>) {
    let (st, tx, feed, ..) = keyboard_session();
    st.shared.output_latency.observe(Some(std::time::Duration::from_micros(frames * 1_000_000 / 48_000)), 480, 48_000);
    feed.set_clock(1_000);
    (st, tx, feed)
}

/// Fills `out` as one device callback does: in parts of `part` frames, each told the callback's whole frame
/// count. A `part` of 0 fills the whole buffer in one part.
fn fill_callback(st: &mut AudioState, out: &mut [f32], part: usize) {
    let frames = out.len() / 2;
    if part == 0 {
        st.fill(out, 2);
        return;
    }
    for (index, chunk) in out.chunks_mut(part * 2).enumerate() {
        st.chunk_offset = index * part;
        st.fill_part(chunk, 2, frames);
    }
    st.chunk_offset = 0;
}

/// The short post-roll drain, with the device buffer filled in parts of `part` frames.
fn short_post_roll_drains(part: usize) {
    let (mut st, tx, feed) = latent_keyboard_session(480);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Punch(Some(Range::new(48_000, 48_960)), true)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: Some(49_080), looped: None }).unwrap();
    fill_callback(&mut st, &mut [0.0; 2400], part);
    assert!(st.shared.playing.load(Ordering::Relaxed), "part {part}");
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 49_080);
    feed.set_clock(18_000);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(26_000);
    let mut monitored = [0.0; 960];
    fill_callback(&mut st, &mut monitored, part);
    assert!(monitored.iter().any(|x| *x != 0.0), "live MIDI still sounds during the drain");
    assert!(st.shared.playing.load(Ordering::Relaxed), "part {part}");
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 49_080);
    feed.set_clock(29_000);
    feed.receive(0, &[0x80, 60, 0]);
    feed.set_clock(36_000);
    fill_callback(&mut st, &mut monitored, part);
    assert!(!st.shared.playing.load(Ordering::Relaxed));
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 49_080);
    let mut events = Vec::new();
    feed.take_recorded(&mut events);
    assert_eq!(events.iter().map(|e| e.at).collect::<Vec<_>>(), [48_336, 48_864]);
}

/// The device buffer can straddle the heard punch-out even when the post-roll
/// equals or exceeds the reported delay. Its later parts are still the same callback.
#[test]
fn midi_punch_keeps_the_last_event_when_one_fill_spans_the_whole_post_roll() {
    for end in [49_440, 49_482] {
        let (mut st, tx, feed) = latent_keyboard_session(480);
        tx.send(Cmd::Recording(true, 0)).unwrap();
        tx.send(Cmd::Punch(Some(Range::new(48_000, 48_960)), true)).unwrap();
        tx.send(Cmd::Play { id: 0, from: 48_000, end: Some(end), looped: None }).unwrap();
        fill_callback(&mut st, &mut [0.0; 3072], 480);
        assert!(st.shared.playing.load(Ordering::Relaxed), "end: {end}");
        assert_eq!(st.shared.position.load(Ordering::Relaxed), end);
        feed.set_clock(27_000);
        feed.receive(0, &[0x90, 60, 100]);
        feed.set_clock(33_000);
        fill_callback(&mut st, &mut [0.0; 960], 480);
        assert!(!st.shared.playing.load(Ordering::Relaxed));
        assert_eq!(st.shared.position.load(Ordering::Relaxed), end);
        let mut events = Vec::new();
        feed.take_recorded(&mut events);
        assert_eq!(events.iter().map(|e| e.at).collect::<Vec<_>>(), [48_768]);
    }
}

#[test]
fn short_post_roll_drains_midi_without_moving_the_playhead_past_the_end() {
    short_post_roll_drains(0);
}

#[test]
fn short_post_roll_drains_midi_when_the_device_buffer_is_filled_in_parts() {
    // Parts that end before, at and after the end of the timeline, and one longer than the whole buffer.
    for part in [100, 256, 480, 1_000, 5_000] {
        short_post_roll_drains(part);
    }
}

#[test]
fn recorded_midi_is_placed_where_it_was_heard_one_output_latency_before_the_rendered_position() {
    // 480 frames (10 ms) from a callback to when its first frame is heard.
    let (mut st, tx, feed) = latent_keyboard_session(480);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // A key goes down 2 ms (96 frames) before the next callback, and up 2 ms before the one
    // after. That callback renders from 49 024, which the player hears 480 frames later: what
    // the player heard when the key went down was 49 024 - 96 - 480.
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(3_000);
    st.fill(&mut out, 2);
    feed.receive(0, &[0x80, 60, 0]);
    feed.set_clock(5_000);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 49_024 - 96 - 480), (0x80, 50_048 - 96 - 480)]);
    // Without a reported latency (the silent clock), the rendered position is all there is.
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1_000);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(3_000);
    st.fill(&mut out, 2);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| e.at).collect::<Vec<_>>(), [49_024 - 96]);
}

#[test]
fn recorded_midi_is_still_placed_by_the_last_report_after_a_stream_error() {
    // An error that marks the stream lost hides the figures; a stream that keeps running (an ASIO
    // driver can report an error and go on) keeps its offset: the key is placed as without the error.
    let (mut st, tx, feed) = latent_keyboard_session(480);
    st.shared.output_latency.lose();
    assert_eq!(st.shared.output_latency.get(), None, "the figure is hidden");
    assert_eq!(st.shared.output_latency.recent(), None, "the figure is hidden");
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(3_000);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 49_024 - 96 - 480)]);
}

#[test]
fn the_output_latency_is_counted_at_the_transport_speed() {
    let (mut st, tx, feed) = latent_keyboard_session(480);
    // Half speed: the 10 ms the player is behind cover 240 session frames.
    st.shared.speed.store(500, Ordering::Relaxed);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    // 1024 device frames at half speed are 512 session frames.
    assert_eq!(rec.iter().map(|e| e.at).collect::<Vec<_>>(), [48_000 + 512 - 240]);
}

#[test]
fn midi_played_before_the_first_beat_of_a_pass_from_stop_is_heard_at_its_start() {
    // 2400 frames (50 ms): more than a callback. Nothing of the timeline is heard in the first
    // 50 ms after Play, so a key played then is at the start of the pass, not before it.
    let (mut st, tx, feed) = latent_keyboard_session(2_400);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    // Two callbacks on, the player hears 48 000 + 2048 + 1024 - 2400.
    st.fill(&mut out, 2);
    feed.receive(0, &[0x80, 60, 0]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 48_000), (0x80, 48_000 + 3072 - 2400)]);
}

#[test]
fn without_an_output_latency_what_a_callback_reads_goes_before_its_playhead() {
    // No output latency reported: the player hears the frame the render is at.
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1_000);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // A key less than a frame before the callback that renders from 1024, then Stop: the player
    // had heard 1023, and the pass, which stops at 1024, keeps the key.
    feed.receive(0, &[0x90, 60, 100]);
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    let pass = feed.end_pass();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 1023)]);
}

#[test]
fn a_pass_ended_on_the_fly_ends_where_it_was_heard() {
    let (mut st, tx, feed) = latent_keyboard_session(480);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    for _ in 0..3 {
        st.fill(&mut out, 2);
    }
    // The playhead is at 3072; a key just before recording ends, playback going on.
    feed.receive(0, &[0x90, 60, 100]);
    let pass = feed.end_pass();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| e.at).collect::<Vec<_>>(), [3072 - 480]);
    assert_eq!(feed.stopped_at(pass), Some(3072 - 480), "the stop is where the player was");
    assert_eq!(feed.stopped_rendered_at(pass), Some(3072), "and the render position of the same moment");
}

#[test]
fn a_pass_that_played_to_its_end_says_the_transport_got_there() {
    // Playback stops by itself at 2048; the player still hears an output latency short of it.
    let (mut st, tx, feed) = latent_keyboard_session(480);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: Some(2048), looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    for _ in 0..3 {
        st.fill(&mut out, 2);
    }
    let pass = feed.end_pass();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    assert_eq!(feed.stopped_at(pass), Some(2048 - 480), "heard an output latency short of the end");
    assert_eq!(feed.stopped_rendered_at(pass), Some(2048), "the transport got to the end");
}

#[test]
fn loop_recording_puts_what_was_heard_before_the_loop_went_round_in_the_round_before() {
    // The loop is four callbacks long; the player is 1440 frames (30 ms) behind the render,
    // more than a callback.
    let (mut st, tx, feed) = latent_keyboard_session(1_440);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 4096)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // Five callbacks on, the render has gone round (it renders 0..1024 of the next round), but
    // the player still hears the round before, at 1024 - 1440 + 4096.
    for _ in 0..4 {
        st.fill(&mut out, 2);
    }
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 4096 + 1024 - 1440)], "the round is not marked yet: {rec:?}");
    // A callback later the player has heard the loop go round: the mark comes before what is
    // played next.
    feed.receive(0, &[0x80, 60, 0]);
    st.fill(&mut out, 2);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(midi::RecordedMidi::WRAP, 4096), (0x80, 2048 - 1440)], "{rec:?}");
}

#[test]
fn a_loop_pass_stopped_before_the_player_heard_the_loop_go_round_stops_in_the_round_before() {
    let (mut st, tx, feed) = latent_keyboard_session(1_440);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 4096)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    for _ in 0..5 {
        st.fill(&mut out, 2);
    }
    // The render is in the second round, the player in the first: a key, then Stop.
    feed.receive(0, &[0x90, 62, 100]);
    let pass = feed.end_pass();
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    // No round is marked: the player never heard the loop go round, and a key held to the stop
    // is not held into a round nobody heard.
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 4096 + 1024 - 1440)], "{rec:?}");
    assert_eq!(feed.stopped_at(pass), Some(4096 + 1024 - 1440));
    // The next pass starts with no round owed.
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 4096)) }).unwrap();
    st.fill(&mut out, 2);
    st.fill(&mut out, 2);
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 64, 100]);
    st.fill(&mut out, 2);
    rec.clear();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 3072 - 1440)], "{rec:?}");
}

#[test]
fn a_loop_pass_whose_stop_and_end_reach_two_callbacks_stops_in_the_round_the_player_heard() {
    let (mut st, tx, feed) = latent_keyboard_session(1_440);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 4096)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    for _ in 0..5 {
        st.fill(&mut out, 2);
    }
    // The render is at 1024 of the second round, the player at 1024 - 1440 + 4096 of the first:
    // a key, then the Stop. The command that ends the pass only reaches the next callback, which
    // no longer plays the loop.
    feed.receive(0, &[0x90, 62, 100]);
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut out, 2);
    let pass = feed.end_pass();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    // The pass still stops in the round the player was hearing, and no round nobody heard is
    // marked.
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 4096 + 1024 - 1440)], "{rec:?}");
    assert_eq!(feed.stopped_at(pass), Some(4096 + 1024 - 1440));
}

#[test]
fn a_loop_pass_does_not_stop_before_what_its_take_holds_when_the_output_latency_grows() {
    let (mut st, tx, feed) = latent_keyboard_session(128);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 8192)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // A key, heard at 1024 - 128 and still held when the pass ends.
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    // The output latency grows to 1920 frames (40 ms) before the pass ends: the heard playhead,
    // 2048 - 1920, is now before the key.
    st.shared.output_latency.observe(Some(std::time::Duration::from_micros(40_000)), 480, 48_000);
    let pass = feed.end_pass();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 1024 - 128)]);
    assert_eq!(feed.stopped_at(pass), Some(1024 - 128), "not before the key the take holds");
}

#[test]
fn a_loop_pass_moved_back_stops_where_it_was_heard_after_the_move() {
    let (mut st, tx, feed) = latent_keyboard_session(128);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 8192)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    for _ in 0..4 {
        st.fill(&mut out, 2);
    }
    // A key at 4096 - 128, then the playhead moves back to 100.
    feed.receive(0, &[0x90, 60, 100]);
    tx.send(Cmd::Locate(100)).unwrap();
    st.fill(&mut out, 2);
    let pass = feed.end_pass();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    st.fill(&mut out, 2);
    assert!(feed.captured(pass));
    // How far the take reached before the move does not hold the stop there.
    assert_eq!(feed.stopped_at(pass), Some(100 + 1024 - 128));
}

#[test]
fn a_loop_pass_moved_while_a_round_is_owed_records_what_follows_from_the_new_place() {
    let (mut st, tx, feed) = latent_keyboard_session(1_440);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 4096)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    for _ in 0..5 {
        st.fill(&mut out, 2);
    }
    // The render is at 1024 of the second round, which the player has not heard yet: that round
    // is owed. The playhead moves to 100, and a key comes a callback later, within the first
    // output latency after the move.
    tx.send(Cmd::Locate(100)).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    // Nothing of the round owed before the move: the key is at the new place, and no mark of a
    // round is in the take.
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 100)], "{rec:?}");
}

#[test]
fn a_loop_played_from_inside_keeps_what_is_heard_before_that_point_in_later_rounds() {
    // Playback starts at 2048, inside the loop 0..4096; Record comes in the second round.
    let (mut st, tx, feed) = latent_keyboard_session(480);
    tx.send(Cmd::Play { id: 0, from: 2048, end: None, looped: Some(Range::new(0, 4096)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    for _ in 0..3 {
        st.fill(&mut out, 2);
    }
    // The render went round and stands at 1024 of the second round.
    feed.begin_pass();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    st.fill(&mut out, 2);
    feed.receive(0, &[0x90, 60, 100]);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 2048 - 480)], "not moved up to where playback began: {rec:?}");
}

/// Runs a callback in which, after the MIDI queue was read, a key goes down 3 ms before the
/// commands are read, and the UI sends `first` (a move, say) and ends the record pass: both
/// commands reach this one callback. Returns the take and the pass.
fn a_key_then_a_command_and_the_end_of_the_pass_in_one_callback(
    st: &mut AudioState,
    tx: &Sender<Cmd>,
    feed: &Arc<midi::MidiFeed>,
    first: Cmd,
) -> (Vec<midi::RecordedMidi>, u64) {
    let ended = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (f, tx2, e) = (Arc::clone(feed), tx.clone(), Arc::clone(&ended));
    let mut first = Some(first);
    st.before_commands = Some(Box::new(move || {
        if let Some(first) = first.take() {
            f.set_clock(2_000);
            f.receive(0, &[0x90, 60, 100]);
            f.set_clock(5_000);
            let pass = f.end_pass();
            e.store(pass, Ordering::Relaxed);
            let _ = tx2.send(first);
            let _ = tx2.send(Cmd::Recording(false, pass));
        }
    }));
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    st.before_commands = None;
    let pass = ended.load(Ordering::Relaxed);
    assert!(pass != 0 && feed.captured(pass));
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    (rec, pass)
}

#[test]
fn a_move_read_with_the_end_of_a_pass_does_not_move_what_the_pass_recorded() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1_000);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The callback renders from 1024; the key went down 3 ms (144 frames) before it read its
    // commands. The move to 48 000 is the next pass's floor, not this one's.
    let (rec, _) = a_key_then_a_command_and_the_end_of_the_pass_in_one_callback(&mut st, &tx, &feed, Cmd::Locate(48_000));
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 1024 - 144)]);
}

#[test]
fn a_move_read_with_the_end_of_a_loop_pass_does_not_move_where_the_pass_stopped() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1_000);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 8192)) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    let (rec, pass) = a_key_then_a_command_and_the_end_of_the_pass_in_one_callback(&mut st, &tx, &feed, Cmd::Locate(6_000));
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 1024 - 144)]);
    assert_eq!(feed.stopped_at(pass), Some(1024), "where the pass stopped, not where the playhead moved to");
}

#[test]
fn a_play_read_with_the_end_of_a_loop_pass_keeps_the_round_the_player_was_still_hearing() {
    // 2048 frames from a callback to when its first frame is heard.
    let (mut st, tx, feed) = latent_keyboard_session(2048);
    let l = Range::new(0, 8192);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(l) }).unwrap();
    let mut out = vec![0.0f32; 2048];
    // Nine callbacks: the render has gone round once and stands at 1024, while the player still
    // hears 7168 of the first round. That round is owed to what arrives next.
    (0..9).for_each(|_| st.fill(&mut out, 2));
    // The key went down 144 frames before the callback read its commands, at 1024 - 144 - 2048
    // of the round the player was hearing. The Play read with the end of the pass starts the
    // next one; it does not take back the round this one still owes.
    let (rec, pass) =
        a_key_then_a_command_and_the_end_of_the_pass_in_one_callback(&mut st, &tx, &feed, Cmd::Play { id: 0, from: 0, end: None, looped: Some(l) });
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 1024 - 144 - 2048 + 8192)]);
    assert_eq!(feed.stopped_at(pass), Some(1024 - 2048 + 8192), "where the player was when the pass stopped");
}

#[test]
fn a_new_sample_rate_read_with_the_end_of_a_pass_does_not_change_how_far_back_it_was_heard() {
    // 480 frames (10 ms) at 48 kHz from a callback to when its first frame is heard.
    let (mut st, tx, feed) = latent_keyboard_session(480);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The pass was rendered at 48 kHz: the key, 3 ms (144 frames) before the commands, was heard
    // at 1024 - 144 - 480. A session at 96 kHz read with the end of the pass does not count its
    // age and the latency in frames of the new rate.
    let mut s = soundcraft_model::Session::clone(&st.session);
    s.sample_rate = soundcraft_time::SampleRate::new(96_000).unwrap();
    let (rec, _) = a_key_then_a_command_and_the_end_of_the_pass_in_one_callback(&mut st, &tx, &feed, Cmd::Session(Arc::new(s), Vec::new(), None));
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 1024 - 144 - 480)]);
}

/// A pass started with Play over 1024-frame callbacks (21 333 µs at 48 kHz), with a burst of
/// controller changes every 100 µs; the second callback that reads them runs `late` µs late.
/// The recorded values, in the order the take places them (by position; same place: as written).
fn a_burst_read_by_a_late_callback(late: i64) -> Vec<(Samples, u8)> {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    feed.set_clock(0);
    st.fill(&mut out, 2);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    let (mut value, mut t) = (0u8, 21_333);
    for callback in 1..=3i64 {
        let read_at = 21_333 * (callback + 1) + if callback == 2 { late } else { 0 };
        while t < read_at {
            feed.set_clock(t);
            feed.receive(0, &[0xB0, 1, value]);
            value = (value + 1) & 0x7F;
            t += 100;
        }
        feed.set_clock(read_at);
        st.fill(&mut out, 2);
    }
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let mut placed: Vec<(Samples, u8)> = rec.iter().filter(|e| e.status == 0xB0).map(|e| (e.at, e.data2)).collect();
    placed.sort_by_key(|e| e.0);
    placed
}

#[test]
fn a_callback_that_runs_late_does_not_place_what_it_reads_before_what_was_played_earlier() {
    // 640 values, one every 100 µs over three callbacks, in the order they were played.
    let played: Vec<u8> = (0..640u16).map(|i| (i & 0x7F) as u8).collect();
    let on_time = a_burst_read_by_a_late_callback(0);
    assert_eq!(on_time.iter().map(|e| e.1).collect::<Vec<_>>(), played, "on time: the whole burst, in order");
    for late in [1_000, 3_000] {
        let placed = a_burst_read_by_a_late_callback(late);
        assert_eq!(placed.iter().map(|e| e.1).collect::<Vec<_>>(), played, "{late} µs late: the whole burst, in the order played");
        // Nothing moves later than where it was played, nor earlier than its callback's lateness.
        for (p, o) in placed.iter().zip(&on_time) {
            assert!(p.0 <= o.0 && o.0 - p.0 <= late * 48 / 1000 + 1, "{late} µs late: {p:?} against {o:?}");
        }
    }
}

#[test]
fn a_release_read_by_a_late_callback_does_not_come_before_its_key() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    feed.set_clock(0);
    st.fill(&mut out, 2);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    // The key goes down at the end of one callback, its release 0.5 ms later, at the start of
    // the next one, which runs 3 ms late.
    feed.set_clock(42_500);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(42_666);
    st.fill(&mut out, 2);
    feed.set_clock(43_000);
    feed.receive(0, &[0x80, 60, 0]);
    feed.set_clock(42_666 + 21_333 + 3_000);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let at = |status| rec.iter().find(|e| e.status == status).map(|e| e.at).unwrap();
    assert!(at(0x80) >= at(0x90), "{rec:?}");
}

#[test]
fn a_pass_begun_while_playing_keeps_the_order_of_what_it_wrote_before_its_start_was_read() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    feed.set_clock(0);
    st.fill(&mut out, 2);
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    // Record while the transport runs. The callback writes the key to the take before it reads
    // the command that starts the pass; the release comes at the start of the next callback,
    // which runs 3 ms late.
    feed.set_clock(42_000);
    feed.begin_pass();
    feed.set_clock(42_500);
    feed.receive(0, &[0x90, 60, 100]);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    feed.set_clock(42_666);
    st.fill(&mut out, 2);
    feed.set_clock(43_000);
    feed.receive(0, &[0x80, 60, 0]);
    feed.set_clock(42_666 + 21_333 + 3_000);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    let at = |status| rec.iter().find(|e| e.status == status).map(|e| e.at).unwrap();
    assert!(at(0x80) >= at(0x90), "{rec:?}");
}

#[test]
fn what_the_end_of_a_pass_takes_in_does_not_go_before_what_the_callback_wrote_first() {
    // No output latency reported (WASAPI, the silent clock).
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1_000);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2048];
    st.fill(&mut out, 2);
    // The callback that renders from 1024 reads a key less than a frame old; its release comes
    // before the callback reads the command that ends the pass, and is taken in by the capture
    // that ends it.
    feed.receive(0, &[0x90, 60, 100]);
    let (f, tx2) = (Arc::clone(&feed), tx.clone());
    st.before_commands = Some(Box::new(move || {
        f.receive(0, &[0x80, 60, 0]);
        let pass = f.end_pass();
        let _ = tx2.send(Cmd::Recording(false, pass));
    }));
    st.fill(&mut out, 2);
    st.before_commands = None;
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().map(|e| (e.status, e.at)).collect::<Vec<_>>(), [(0x90, 1023), (0x80, 1023)], "{rec:?}");
}

#[test]
fn a_pass_moved_back_places_what_follows_where_it_was_heard_after_the_move() {
    let (mut st, tx, feed, ..) = keyboard_session();
    let mut out = vec![0.0f32; 2048];
    feed.set_clock(0);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    feed.set_clock(20_000);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(21_333);
    st.fill(&mut out, 2);
    // The playhead moves back to 1000 and renders 1000..2024; a key 1 ms (48 frames) before the
    // next callback is not held behind the one written at 48 961 before the move.
    tx.send(Cmd::Locate(1_000)).unwrap();
    feed.set_clock(42_666);
    st.fill(&mut out, 2);
    feed.set_clock(62_999);
    feed.receive(0, &[0x90, 62, 100]);
    feed.set_clock(63_999);
    st.fill(&mut out, 2);
    let mut rec = Vec::new();
    feed.take_recorded(&mut rec);
    assert_eq!(rec.iter().filter(|e| e.data1 == 62).map(|e| e.at).collect::<Vec<_>>(), [2024 - 48], "{rec:?}");
}

#[test]
fn a_new_pass_from_an_earlier_place_is_not_held_behind_where_the_last_one_ended() {
    let (mut st, tx, feed, ..) = keyboard_session();
    feed.set_clock(1);
    let pass = |st: &mut AudioState, from: Samples| {
        let mut out = vec![0.0f32; 2048];
        tx.send(Cmd::Recording(true, 0)).unwrap();
        feed.begin_pass();
        tx.send(Cmd::Play { id: 0, from, end: None, looped: None }).unwrap();
        st.fill(&mut out, 2);
        st.fill(&mut out, 2);
        feed.receive(0, &[0x90, 60, 100]);
        st.fill(&mut out, 2);
        tx.send(Cmd::Stop).unwrap();
        tx.send(Cmd::Recording(false, feed.end_pass())).unwrap();
        st.fill(&mut out, 2);
        let mut rec = Vec::new();
        feed.take_recorded(&mut rec);
        rec.iter().find(|e| e.status == 0x90).map(|e| e.at)
    };
    let first = pass(&mut st, 96_000).unwrap();
    let second = pass(&mut st, 0).unwrap();
    assert!(first >= 96_000 && second < 96_000, "the second pass is recorded where it was played: {first} then {second}");
}

/// Some synths take a second or more for their first block. An instrument plays nothing while the
/// transport is stopped, so without this the first block came in the middle of playback.
#[test]
fn a_synth_that_is_slow_to_start_has_started_before_the_audio_thread_gets_it() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:org.soundcraft.test.menu_isolation_b"));
    let mut live = side.prepare(&s, &StateGenerations::new()).pop().expect("the test plugin loads").plugin;
    // This one's state ends with how often it has started.
    let mut state = live.state_reader().expect("it gives its state");
    let mut starts = move || state.save_state().and_then(|s| s.last().copied());
    assert_eq!(starts(), Some(1), "started when it was made");
    gain_of(live.as_mut());
    assert_eq!(starts(), Some(1), "its first block for the audio thread doesn't start it again");
}

/// Until the audio thread has the disarmed track it can still play it the MIDI input, which may change
/// its plugins: what they hold is read after that, and a freeze made meanwhile doesn't forget them.
#[test]
fn a_disarmed_frozen_track_is_read_once_the_audio_thread_has_it() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let (tx, rx) = channel();
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let track = s.track_mut(t).unwrap();
    track.mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    track.frozen = true;
    track.mixer.record_arm = true;
    let shared = Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::default()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    });
    let mut audio = AudioState::new(rx, shared, Arc::new(Session::default()), 48_000.0, channel().0);
    let mut out = vec![0.0f32; 2 * 512];
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    audio.fill(&mut out, 2);
    assert!(side.take_settled().is_empty(), "armed");
    s.track_mut(t).unwrap().mixer.record_arm = false;
    assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
    assert!(side.take_settled().is_empty(), "the audio thread still has the armed one");
    side.forget_touched(&[t], &[]);
    audio.fill(&mut out, 2);
    assert_eq!(side.take_settled(), [(t, 0)]);
}

/// Arming a frozen track lets MIDI input change its plugins as soon as the audio thread has the
/// session, so what they held is read before it can: from a session sent on its own, from one that
/// takes the place of a waiting one, and from a plugin that comes with it.
#[test]
fn what_a_frozen_plugin_holds_is_read_before_the_audio_thread_can_have_the_armed_track() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    for waiting in [false, true] {
        let (tx, rx) = channel();
        let mut side = Side::new(48_000.0, channel().1);
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let track = s.track_mut(t).unwrap();
        track.mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
        track.frozen = true;
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        let slot = side.last_publication().unwrap();
        if !waiting {
            side.seal_publication();
        }
        // The first session was sent; nothing newer may be there when the plugin is read.
        assert!(rx.try_recv().is_ok());
        side.states.insert(
            (t, 0),
            Box::new(move || {
                let armed = |s: &soundcraft_mix::PreparedSendSession| s.tracks.iter().any(|t| t.mixer.record_arm);
                let late = rx.try_recv().is_ok() || slot.lock().unwrap().session.as_ref().is_some_and(armed);
                Some(vec![u8::from(late)])
            }),
        );
        s.track_mut(t).unwrap().mixer.record_arm = true;
        assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
        assert_eq!(side.take_untouched(), [(t, 0, vec![0])], "waiting: {waiting}");
    }
    // A new plugin's settings are read with the plan, which comes before anything is sent.
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let track = s.track_mut(t).unwrap();
    track.mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    track.frozen = true;
    track.mixer.record_arm = true;
    let held = side.held_when_planned(&s).remove(0).expect("read with the plan");
    side.prepare(&s, &StateGenerations::new());
    assert_eq!(side.take_untouched(), [(t, 0, held)], "given once");
}

/// ASIO stamps both streams' callbacks of one buffer switch with one `systemTime`, which the ASIO
/// SDK derives from `timeGetTime()` (whole milliseconds, ASIO4ALL among others): callbacks 256
/// frames (5.333 ms) apart are 5 or 6 ms apart on that clock. A punch on the fly whose record pass
/// begins one output callback after the input was armed (the UI thread got to
/// `Player::set_recording` only after that callback) has its record stamp from the next buffer
/// switch and its first capture from the one before: projected across the two, the clock placed
/// the take 32 samples early or 16 late. So did one whose input missed the buffer switch whose
/// output latched the record stamp. Each is placed as when both come from one buffer switch.
#[test]
fn a_record_stamp_one_asio_buffer_from_the_first_capture_places_the_take_as_one_in_step() {
    use std::time::{Duration, Instant};
    let rate = 48_000.0;
    let (input_latency, output_latency) = (Duration::from_secs_f64(320.0 / rate), Duration::from_secs_f64(344.0 / rate));
    let round_trip = Some(input_latency + output_latency);
    let t0 = Instant::now();
    // Buffer switch `k`: its exact time, and its `systemTime` as ASIO4ALL gives it (whole ms).
    let exact = |k: u32| t0 + Duration::from_nanos(u64::from(k) * 16_000_000 / 3);
    let system = |k: u32| 1_000.0 + (f64::from(k) * 16.0 / 3.0).floor() / 1_000.0;
    // The input callback of buffer switch `k` runs first and captures its block (as `build_input`
    // latches it: the callback less the input latency, on the clock and by the callback).
    let capture = |k: u32| latency::Moment {
        at: latency::shift(exact(k), -input_latency.as_secs_f64()).unwrap(),
        clock: Some(system(k) - input_latency.as_secs_f64()),
    };
    #[derive(Clone, Copy, Debug)]
    enum Order {
        /// Armed and begun before buffer switch `armed`.
        InStep,
        /// Armed before it, begun after its output callback.
        BegunLate,
        /// Begun before its output callback, armed after its input callback.
        ArmedLate,
    }
    let place = |armed: u32, order: Order| {
        let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![vec![0.0; 48_000]; 2]);
        st.shared.output_latency.observe(Some(output_latency), 480, 48_000);
        let fill = |st: &mut AudioState, k: u32| {
            st.callback_at = Some(exact(k) + Duration::from_micros(20));
            st.playback_clock = Some(system(k) + output_latency.as_secs_f64());
            st.fill(&mut [0.0; 512], 2);
        };
        for k in 0..armed {
            fill(&mut st, k);
        }
        // The take starts at the playhead as the input is armed.
        let start = st.shared.position.load(Ordering::Relaxed);
        let captured = capture(if matches!(order, Order::ArmedLate) { armed + 1 } else { armed });
        let begin = || {
            st.shared.heard.begin_record();
            tx.send(Cmd::Recording(true, 0)).unwrap();
        };
        if !matches!(order, Order::BegunLate) {
            begin();
        }
        fill(&mut st, armed);
        if matches!(order, Order::BegunLate) {
            st.shared.heard.begin_record();
            tx.send(Cmd::Recording(true, 0)).unwrap();
        }
        for k in armed + 1..armed + 8 {
            fill(&mut st, k);
        }
        let (heard, _) = st.shared.heard.take_start_heard(start as f64, rate, None, Some(captured), Some(input_latency)).unwrap();
        (start, latency::placement_offset(heard, captured, rate, round_trip))
    };
    // Every phase of the millisecond clock against the 5.333 ms buffer.
    for armed in 4..10 {
        let start = i64::from(armed) * 256;
        assert_eq!(place(armed, Order::InStep), (start, 664), "{armed}: the stamp and the capture of one buffer switch");
        assert_eq!(place(armed, Order::BegunLate), (start, 664), "{armed}: the record stamp a buffer switch after the first capture");
        // The take's first sample is a buffer later than in step.
        assert_eq!(place(armed, Order::ArmedLate), (start, 408), "{armed}: the first capture a buffer switch after the record stamp");
    }
}

/// Reports once, from what happens while its window is first drawn.
struct Burst(bool, Vec<(String, f32)>);

impl PluginEditor for Burst {
    fn open(&mut self) -> Result<(), String> {
        self.0 = true;
        self.1 = vec![("7".into(), 1.0)];
        Ok(())
    }
    fn close(&mut self) {
        self.0 = false;
    }
    fn is_open(&self) -> bool {
        self.0
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        std::mem::take(&mut self.1)
    }
}

#[test]
fn reports_from_a_slow_first_frame_of_a_window_are_not_edits() {
    let mut side = Side::new(48_000.0, channel().1);
    let k = (TrackId(1), 0);
    side.add_editor(k, Box::new(Burst(false, Vec::new())));
    side.open_editor(k).unwrap();
    side.heard.get_mut(&k).unwrap().opened = std::time::Instant::now().checked_sub(OPENING * 2);
    assert!(side.editor_edits().is_empty(), "reported while its window opened, read late");
}

#[test]
fn an_edit_handed_over_after_the_window_closed_still_counts() {
    let k = (TrackId(1), 0);
    for with_a_block in [true, false] {
        let mut side = Side::new(48_000.0, channel().1);
        let late = Arc::new(Mutex::new(Vec::new()));
        side.add_editor(k, Box::new(Late(false, late.clone(), with_a_block)));
        let report = |v: f32| late.lock().unwrap().push(("7".to_string(), v));
        side.open_editor(k).unwrap();
        opened_a_while_ago(&mut side, k);
        side.editors.get_mut(&k).unwrap().close();
        for _ in 0..3 {
            assert!(side.editor_edits().is_empty(), "stopped: nothing handed over yet");
        }
        report(0.25);
        assert_eq!(side.editor_edits().len(), usize::from(with_a_block), "playing again");
        report(1.0);
        assert!(side.editor_edits().is_empty(), "what follows is its own");
    }
}

#[test]
fn an_edit_handed_over_after_the_window_was_opened_again_still_counts() {
    let k = (TrackId(1), 0);
    let mut side = Side::new(48_000.0, channel().1);
    let late = Arc::new(Mutex::new(Vec::new()));
    side.add_editor(k, Box::new(Late(false, late.clone(), true)));
    side.open_editor(k).unwrap();
    opened_a_while_ago(&mut side, k);
    side.editors.get_mut(&k).unwrap().close();
    assert!(side.editor_edits().is_empty(), "stopped: nothing handed over yet");
    side.open_editor(k).unwrap();
    for _ in 0..3 {
        assert!(side.editor_edits().is_empty(), "stopped: nothing handed over yet");
    }
    late.lock().unwrap().push(("7".to_string(), 0.25));
    assert_eq!(side.editor_edits().len(), 1, "playing again, the window opening");
    late.lock().unwrap().push(("7".to_string(), 1.0));
    assert!(side.editor_edits().is_empty(), "what follows, while the window opens, is its own");
}

#[test]
fn what_moves_with_a_value_set_while_stopped_counts_when_a_block_hands_it_over() {
    let k = (TrackId(1), 0);
    for with_a_block in [true, false] {
        let mut side = Side::new(48_000.0, channel().1);
        let late = Arc::new(Mutex::new(Vec::new()));
        side.add_editor(k, Box::new(Late(false, late.clone(), with_a_block)));
        late.lock().unwrap().push(("7".to_string(), 1.0));
        assert!(side.editor_edits().is_empty(), "what it loaded with is its own");
        side.value_set(k);
        for _ in 0..3 {
            assert!(side.editor_edits().is_empty(), "stopped: nothing handed over yet");
        }
        side.heard.get_mut(&k).unwrap().set = std::time::Instant::now().checked_sub(OPENING * 2);
        late.lock().unwrap().push(("7".to_string(), 0.25));
        assert_eq!(side.editor_edits().len(), usize::from(with_a_block), "playing again");
        late.lock().unwrap().push(("7".to_string(), 1.0));
        assert!(side.editor_edits().is_empty(), "what follows is its own");
    }
}

#[test]
fn a_value_set_while_stopped_waits_for_playback_and_no_longer() {
    let k = (TrackId(1), 0);
    let long_ago = || std::time::Instant::now().checked_sub(OPENING * 2);
    for reports in [true, false] {
        let mut side = Side::new(48_000.0, channel().1);
        let (late, blocks) = (Arc::new(Mutex::new(vec![("7".to_string(), 1.0)])), Arc::new(AtomicU64::new(0)));
        side.add_editor(k, Box::new(Counted(false, late.clone(), blocks.clone())));
        assert!(side.editor_edits().is_empty(), "what it loaded with is its own");
        side.value_set(k);
        assert!(side.editor_edits().is_empty(), "stopped: nothing handed over yet");
        side.heard.get_mut(&k).unwrap().set = long_ago();
        side.playing = true;
        for _ in 0..2 {
            blocks.fetch_add(1, Ordering::Relaxed);
            if reports {
                late.lock().unwrap().push(("7".to_string(), 0.25));
            }
            assert_eq!(side.editor_edits().len(), usize::from(reports), "what moved with it can come in parts");
        }
        side.heard.get_mut(&k).unwrap().set = long_ago();
        late.lock().unwrap().push(("7".to_string(), 1.0));
        assert!(side.editor_edits().is_empty(), "a while later it speaks for itself again");
    }
}

/// A plugin that hands its reports over with a block, loaded with 1.0 in both of its parameters.
/// The last field says whether a block has run.
struct Loaded(bool, Arc<Mutex<Vec<(String, f32)>>>, Arc<AtomicBool>);

impl PluginEditor for Loaded {
    fn open(&mut self) -> Result<(), String> {
        self.0 = true;
        Ok(())
    }
    fn close(&mut self) {
        self.0 = false;
    }
    fn is_open(&self) -> bool {
        self.0
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        std::mem::take(&mut *self.1.lock().unwrap())
    }
    fn edits_come_with_a_block(&self) -> bool {
        true
    }
    fn blocks_run(&self) -> u64 {
        self.2.load(Ordering::Relaxed).into()
    }
    fn values(&self) -> Vec<(String, f32)> {
        vec![("7".into(), 1.0), ("8".into(), 1.0)]
    }
}

#[test]
fn the_first_block_tells_an_edit_from_the_values_a_plugin_loaded_with() {
    let k = (TrackId(1), 0);
    for how in ["window open", "window closed again", "value set"] {
        let mut side = Side::new(48_000.0, channel().1);
        let (reports, ran) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
        side.add_editor(k, Box::new(Loaded(false, reports.clone(), ran.clone())));
        if how == "value set" {
            side.value_set(k);
        } else {
            side.open_editor(k).unwrap();
            opened_a_while_ago(&mut side, k);
            side.editor_edits();
        }
        if how == "window closed again" {
            side.editors.get_mut(&k).unwrap().close();
        }
        assert!(side.editor_edits().is_empty(), "{how}: stopped, nothing handed over yet");
        if how == "value set" {
            side.heard.get_mut(&k).unwrap().set = std::time::Instant::now().checked_sub(OPENING * 2);
        }
        side.playing = true;
        ran.store(true, Ordering::Relaxed);
        // 8 was turned before the first block; 7 is as the plugin loaded it.
        *reports.lock().unwrap() = vec![("7".into(), 1.0), ("8".into(), 0.25)];
        assert_eq!(side.editor_edits(), vec![(k.0, k.1, "8".to_string(), 0.25)], "{how}");
    }
}

#[test]
fn a_knob_turned_back_to_the_value_a_plugin_loaded_with_counts() {
    let k = (TrackId(1), 0);
    let mut side = Side::new(48_000.0, channel().1);
    let (reports, ran) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
    side.add_editor(k, Box::new(Loaded(false, reports.clone(), ran.clone())));
    side.open_editor(k).unwrap();
    opened_a_while_ago(&mut side, k);
    side.editor_edits();
    side.playing = true;
    ran.store(true, Ordering::Relaxed);
    let turn = |side: &mut Side, id: &str, v: f32| {
        reports.lock().unwrap().push((id.to_string(), v));
        side.editor_edits().len()
    };
    assert_eq!(turn(&mut side, "7", 0.5), 1);
    assert_eq!(turn(&mut side, "7", 1.0), 1, "right away, once it was elsewhere");
    side.heard.get_mut(&k).unwrap().start_ends = Some(std::time::Instant::now());
    assert_eq!(turn(&mut side, "8", 1.0), 1, "or after it has played for a while");
}

/// A block also runs for a monitored input or a MIDI keyboard, with nothing playing.
#[test]
fn a_value_put_back_in_the_window_counts_once_blocks_run_playing_or_not() {
    let k = (TrackId(1), 0);
    for playing in [false, true] {
        let mut side = Side::new(48_000.0, channel().1);
        let (reports, ran) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
        side.add_editor(k, Box::new(Loaded(false, reports.clone(), ran.clone())));
        side.open_editor(k).unwrap();
        opened_a_while_ago(&mut side, k);
        side.editor_edits();
        // SoundCraft's own slider moves 8 away from what the plugin loaded with.
        side.value_set(k);
        side.playing = playing;
        ran.store(true, Ordering::Relaxed);
        side.editor_edits();
        let start = side.heard.get_mut(&k).unwrap();
        assert!(start.start_ends.is_some(), "playing {playing}: the start is timed from the first block");
        start.start_ends = Some(std::time::Instant::now());
        reports.lock().unwrap().push(("8".into(), 1.0));
        assert_eq!(side.editor_edits(), vec![(k.0, k.1, "8".to_string(), 1.0)], "playing {playing}");
    }
}

/// Most plugins report nothing when they load, so having played must be enough to know that is behind them.
#[test]
fn a_value_set_while_stopped_after_playing_waits_for_playback_again() {
    let k = (TrackId(1), 0);
    let long_ago = || std::time::Instant::now().checked_sub(OPENING * 2);
    let mut side = Side::new(48_000.0, channel().1);
    let (reports, ran) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(true)));
    side.add_editor(k, Box::new(Loaded(false, reports.clone(), ran)));
    side.playing = true;
    side.editor_edits();
    side.heard.get_mut(&k).unwrap().start_ends = long_ago();
    side.editor_edits();
    side.playing = false;
    side.value_set(k);
    assert!(side.editor_edits().is_empty(), "stopped: nothing handed over yet");
    side.heard.get_mut(&k).unwrap().set = long_ago();
    side.playing = true;
    reports.lock().unwrap().push(("8".into(), 0.25));
    assert_eq!(side.editor_edits(), vec![(k.0, k.1, "8".to_string(), 0.25)]);
}

/// Reports what the test puts in; the last field says whether it does so with a block, as CLAP does.
struct Late(bool, Arc<Mutex<Vec<(String, f32)>>>, bool);

impl PluginEditor for Late {
    fn open(&mut self) -> Result<(), String> {
        self.0 = true;
        Ok(())
    }
    fn close(&mut self) {
        self.0 = false;
    }
    fn is_open(&self) -> bool {
        self.0
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        std::mem::take(&mut *self.1.lock().unwrap())
    }
    fn edits_come_with_a_block(&self) -> bool {
        self.2
    }
}

/// Reports a value each time its window is built, and hands it over with a block.
struct AtOpen(bool, Vec<(String, f32)>);

impl PluginEditor for AtOpen {
    fn open(&mut self) -> Result<(), String> {
        self.0 = true;
        self.1 = vec![("7".into(), 1.0)];
        Ok(())
    }
    fn close(&mut self) {
        self.0 = false;
    }
    fn is_open(&self) -> bool {
        self.0
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        std::mem::take(&mut self.1)
    }
    fn edits_come_with_a_block(&self) -> bool {
        true
    }
}

#[test]
fn a_window_opened_twice_untouched_while_playing_makes_no_edit() {
    let k = (TrackId(1), 0);
    let mut side = Side::new(48_000.0, channel().1);
    side.playing = true;
    side.add_editor(k, Box::new(AtOpen(false, Vec::new())));
    side.open_editor(k).unwrap();
    assert!(side.editor_edits().is_empty());
    opened_a_while_ago(&mut side, k);
    side.editors.get_mut(&k).unwrap().close();
    assert!(side.editor_edits().is_empty());
    side.open_editor(k).unwrap();
    assert!(side.editor_edits().is_empty(), "the window's own report");
}

/// Loaded like [`Loaded`]; the test counts the blocks, which stand still while the plugin is bypassed.
struct Counted(bool, Arc<Mutex<Vec<(String, f32)>>>, Arc<AtomicU64>);

impl PluginEditor for Counted {
    fn open(&mut self) -> Result<(), String> {
        self.0 = true;
        Ok(())
    }
    fn close(&mut self) {
        self.0 = false;
    }
    fn is_open(&self) -> bool {
        self.0
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        std::mem::take(&mut *self.1.lock().unwrap())
    }
    fn edits_come_with_a_block(&self) -> bool {
        true
    }
    fn blocks_run(&self) -> u64 {
        self.2.load(Ordering::Relaxed)
    }
    fn values(&self) -> Vec<(String, f32)> {
        vec![("7".into(), 1.0), ("8".into(), 1.0)]
    }
}

#[test]
fn a_window_closed_untouched_while_playing_takes_no_later_report() {
    let k = (TrackId(1), 0);
    for touched in [false, true] {
        let mut side = Side::new(48_000.0, channel().1);
        let (reports, blocks) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicU64::new(9)));
        side.add_editor(k, Box::new(Counted(false, reports.clone(), blocks.clone())));
        side.playing = true;
        side.open_editor(k).unwrap();
        opened_a_while_ago(&mut side, k);
        side.editors.get_mut(&k).unwrap().close();
        assert!(side.editor_edits().is_empty());
        blocks.fetch_add(3, Ordering::Relaxed);
        if touched {
            reports.lock().unwrap().push(("8".to_string(), 0.25));
        }
        assert_eq!(side.editor_edits().len(), usize::from(touched), "the last move comes with the next block");
        for _ in 0..3 {
            blocks.fetch_add(3, Ordering::Relaxed);
            assert!(side.editor_edits().is_empty());
        }
        reports.lock().unwrap().push(("8".to_string(), 0.75));
        assert!(side.editor_edits().is_empty(), "touched {touched}: long after, it speaks for itself");
    }
}

#[test]
fn a_value_set_on_a_bypassed_plugin_waits_for_its_next_block() {
    let k = (TrackId(1), 0);
    let long_ago = || std::time::Instant::now().checked_sub(OPENING * 2);
    for before in [0, 9] {
        let mut side = Side::new(48_000.0, channel().1);
        let (reports, blocks) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicU64::new(before)));
        side.add_editor(k, Box::new(Counted(false, reports.clone(), blocks.clone())));
        side.playing = true;
        side.editor_edits();
        side.value_set(k);
        for _ in 0..3 {
            assert!(side.editor_edits().is_empty(), "bypassed: nothing handed over yet");
        }
        side.heard.get_mut(&k).unwrap().set = long_ago();
        for v in [0.25, 0.5] {
            blocks.fetch_add(1, Ordering::Relaxed);
            reports.lock().unwrap().push(("8".to_string(), v));
            assert_eq!(side.editor_edits(), vec![(k.0, k.1, "8".to_string(), v)], "{before} blocks before: it runs again");
        }
        side.heard.get_mut(&k).unwrap().set = long_ago();
        reports.lock().unwrap().push(("8".to_string(), 0.75));
        assert!(side.editor_edits().is_empty(), "a while later it speaks for itself again");
    }
}

#[test]
fn a_first_block_just_as_the_window_starts_to_count_brings_no_start_values() {
    let k = (TrackId(1), 0);
    let mut side = Side::new(48_000.0, channel().1);
    let (reports, blocks) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicU64::new(0)));
    side.add_editor(k, Box::new(Counted(false, reports.clone(), blocks.clone())));
    side.open_editor(k).unwrap();
    opened_a_while_ago(&mut side, k);
    side.playing = true;
    blocks.store(1, Ordering::Relaxed);
    *reports.lock().unwrap() = vec![("7".into(), 1.0), ("8".into(), 0.25)];
    assert_eq!(side.editor_edits(), vec![(k.0, k.1, "8".to_string(), 0.25)], "8 was turned, 7 is as it loaded");
}

/// Stands in for an open output stream: `closed` turns true when the player lets go of it.
struct HeldStream(Arc<AtomicBool>);

impl Drop for HeldStream {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// What a device that opened hands the player, with a stand-in for its stream. The returned
/// receivers are the callback's ends of the player's channels.
fn opened_output(closed: &Arc<AtomicBool>) -> (Tried, Receiver<Cmd>, Sender<Vec<Box<dyn Plugin>>>) {
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let output = OpenOutput {
        shared: Shared::new(),
        stream: Box::new(HeldStream(Arc::clone(closed))),
        returned: channel().1,
        tx,
        grx,
        fault: Arc::default(),
        load: Arc::default(),
        name: "Slow Interface".into(),
        audio_system: None,
        id: "slow".into(),
        channel_names: Vec::new(),
        extras: Default::default(),
        config: cpal::StreamConfig { channels: 2, sample_rate: 48_000, buffer_size: cpal::BufferSize::Default },
        buffer_range: None,
        running: Some(512),
        input: None,
        #[cfg(all(windows, feature = "asio"))]
        asio_device: None,
        #[cfg(all(windows, feature = "asio"))]
        recovery: None,
    };
    (Tried::Opened(Box::new(output)), rx, gtx)
}

/// Poll `ready` for up to five seconds.
fn within_five_seconds<T>(mut ready: impl FnMut() -> Option<T>) -> Option<T> {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(5) {
        if let Some(v) = ready() {
            return Some(v);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    None
}

const SHORT_LIMIT: std::time::Duration = std::time::Duration::from_millis(50);

/// #2222: with Core Audio stuck, opening the output stream never returned, on the thread that was
/// about to show the window.
#[test]
fn an_output_that_never_answers_leaves_the_player_on_the_silent_clock() {
    let session = Arc::new(Session::default());
    // The audio system holds the open until the test ends.
    let (release, held) = channel::<()>();
    let start = std::time::Instant::now();
    let player = Player::open_within(Arc::clone(&session), SHORT_LIMIT, &Default::default(), move || {
        let _ = held.recv();
        Tried::NoDevice
    })
    .started(Arc::clone(&session), &Default::default());
    assert!(start.elapsed() < std::time::Duration::from_secs(2), "the caller waited {:?} for the device", start.elapsed());
    assert!(player.silent && player.output_pending(), "silent clock, still listening for the device");
    assert!(player.late_output(Arc::clone(&session), &Default::default()).is_none(), "nothing has answered yet");
    // The transport runs on the silent clock meanwhile.
    player.play(0, None, None);
    assert!(within_five_seconds(|| (player.position() > 0).then_some(())).is_some(), "the silent clock does not advance");
    // The device answers at last that it cannot be opened: the silent clock stays, nothing is pending.
    drop(release);
    let settled = within_five_seconds(|| {
        assert!(player.late_output(Arc::clone(&session), &Default::default()).is_none(), "there is no device to hand over");
        (!player.output_pending()).then_some(())
    });
    assert!(settled.is_some() && player.silent);
}

/// The opening thread ends without an answer: nothing is pending, since none will come.
#[test]
fn an_opening_thread_that_ends_without_an_answer_leaves_nothing_pending() {
    let session = Arc::new(Session::default());
    let player = Player::open_within(Arc::clone(&session), std::time::Duration::from_secs(5), &Default::default(), || {
        panic!("the audio system gave way (expected in this test)")
    });
    assert!(player.silent && !player.output_pending() && !player.output_answered());
    assert!(player.late_output(session, &Default::default()).is_none());
}

#[test]
fn an_output_that_answers_in_time_is_the_players_device() {
    let session = Arc::new(Session::default());
    let closed = Arc::new(AtomicBool::new(false));
    let (tried, _rx, _gtx) = opened_output(&closed);
    let player = Player::open_within(Arc::clone(&session), std::time::Duration::from_secs(5), &Default::default(), move || tried)
        .started(session, &Default::default());
    assert!(!player.silent && !player.output_pending());
    assert_eq!(
        (player.device_name.as_str(), player.device_rate, player.device_channels, player.device_buffer_running),
        ("Slow Interface", 48_000, 2, Some(512))
    );
    assert!(!closed.load(Ordering::Relaxed), "the player keeps the stream open");
    drop(player);
    assert!(closed.load(Ordering::Relaxed), "and closes it when it goes");
}

#[test]
fn an_output_that_answers_late_is_taken_up_then() {
    let session = Arc::new(Session::default());
    let closed = Arc::new(AtomicBool::new(false));
    let (tried, _rx, _gtx) = opened_output(&closed);
    let (release, held) = channel::<()>();
    let player = Player::open_within(Arc::clone(&session), SHORT_LIMIT, &Default::default(), move || {
        let _ = held.recv();
        tried
    })
    .started(Arc::clone(&session), &Default::default());
    assert!(player.silent && player.output_pending());
    drop(release);
    let late = within_five_seconds(|| player.late_output(Arc::clone(&session), &Default::default()));
    let late = late.expect("the device that answered is handed over");
    assert!(!late.silent && !late.output_pending());
    assert_eq!(late.device_name, "Slow Interface");
    assert!(!player.output_pending(), "handed over once");
    assert!(player.late_output(session, &Default::default()).is_none());
    drop(player);
    assert!(!closed.load(Ordering::Relaxed), "the stream belongs to the new player");
}

/// The input opened before the output comes with the player, once: also with an output that
/// answered after the time limit (the open thread opened both).
#[test]
fn the_input_opened_first_comes_with_the_player_also_when_the_output_answers_late() {
    let session = Arc::new(Session::default());
    let closed = Arc::new(AtomicBool::new(false));
    let (mut tried, _rx, _gtx) = opened_output(&closed);
    if let Tried::Opened(output) = &mut tried {
        let mut input = record::Recorder::detached("Interface", 48_000, 2);
        input.opened_first = true;
        output.input = Some(input);
    }
    let (release, held) = channel::<()>();
    let player = Player::open_within(Arc::clone(&session), SHORT_LIMIT, &Default::default(), move || {
        let _ = held.recv();
        tried
    })
    .started(Arc::clone(&session), &Default::default());
    assert!(player.take_opened_input().is_none(), "the silent clock has no input");
    drop(release);
    let late = within_five_seconds(|| player.late_output(Arc::clone(&session), &Default::default())).expect("the device answered");
    let input = late.take_opened_input().expect("the input opened first comes with the late output");
    assert!(input.opened_first && input.device_name == "Interface");
    assert!(late.take_opened_input().is_none(), "taken once");
}

/// A knob's first move while the device still keeps the player waiting: Undo gives the plugin its own value back on the
/// device too.
#[test]
fn a_first_move_undone_after_the_late_device_took_over_goes_back_to_its_own_value() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let (own, moved) = (gain_state(0.5), gain_state(1.5));
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let gens = StateGenerations::from([((t, 0), 1)]);
    let mut ins = Insert::new("clap:org.soundcraft.test.gain");
    ins.set_state_bytes(&own);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    let (tried, rx, gtx) = opened_output(&Arc::new(AtomicBool::new(false)));
    let (release, held) = channel::<()>();
    let waiting = Player::open_within(Arc::new(s.clone()), SHORT_LIMIT, &Default::default(), move || {
        let _ = held.recv();
        tried
    })
    .started(Arc::new(s.clone()), &gens);

    let insert = |s: &mut Session, f: &dyn Fn(&mut Insert)| f(s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap());
    insert(&mut s, &|i| i.params.extend([("7".into(), 1.5)]));
    waiting.update_session(Arc::new(s.clone()), &gens);
    insert(&mut s, &|i| i.set_state_bytes(&moved));
    drop(release);
    let late = within_five_seconds(|| waiting.late_output(Arc::new(s.clone()), &gens)).expect("the device answered");
    drop(waiting);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    let mut block = || (0..2).for_each(|_| st.fill(&mut [0.0; 2 * BLOCK], 2));
    block();
    assert_eq!(late.side().capture_states(), [(t, 0, moved)], "made from what the session holds");

    // As the window does on Undo.
    insert(&mut s, &|i| i.params.clear());
    late.tx.send(Cmd::GiveOwn(t, 0, "7")).unwrap();
    late.update_session(Arc::new(s), &gens);
    late.tx.send(Cmd::Play { from: 0, end: None, looped: None, id: 0 }).unwrap();
    block();
    assert_eq!(late.side().capture_states(), [(t, 0, own)], "undone");
}

#[test]
fn an_output_that_answers_after_its_player_was_replaced_is_closed() {
    let session = Arc::new(Session::default());
    let closed = Arc::new(AtomicBool::new(false));
    let (tried, _rx, _gtx) = opened_output(&closed);
    let (release, held) = channel::<()>();
    let player = Player::open_within(Arc::clone(&session), SHORT_LIMIT, &Default::default(), move || {
        let _ = held.recv();
        tried
    });
    // Reconnect or Apply replaced the player before the first device answered.
    drop(player);
    drop(release);
    assert!(within_five_seconds(|| closed.load(Ordering::Relaxed).then_some(())).is_some(), "nobody holds the stream, and it stays open");
}

/// Stands in for a stream whose callback the audio system lets go of a moment after the stream is gone, on a thread of
/// its own.
struct SlowRelease(Mutex<Option<ReturnedOnDrop>>);

impl Drop for SlowRelease {
    fn drop(&mut self) {
        let callback = self.0.lock().unwrap().take();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(callback);
        });
    }
}

/// The audio state holds the plugins. It has to come back to the player that got the stream, also when the device
/// answered late, or the plugins are closed on the audio system's thread.
#[test]
fn the_audio_state_of_an_opened_output_goes_with_its_player() {
    let session = Arc::new(Session::default());
    for late in [false, true] {
        let (tried, rx, gtx) = opened_output(&Arc::default());
        let Tried::Opened(mut output) = tried else { panic!("a stand-in for an opened output") };
        let (back, returned) = mpsc::channel();
        let state = AudioState::new(rx, Arc::clone(&output.shared), Arc::clone(&session), 48_000.0, gtx);
        output.stream = Box::new(SlowRelease(Mutex::new(Some(ReturnedOnDrop::new(state, back)))));
        output.returned = returned;
        let to_state = output.tx.clone();
        let (release, held) = channel::<()>();
        let limit = if late { SHORT_LIMIT } else { std::time::Duration::from_secs(5) };
        if !late {
            release.send(()).unwrap();
        }
        let mut player = Player::open_within(Arc::clone(&session), limit, &Default::default(), move || {
            let _ = held.recv();
            Tried::Opened(output)
        });
        assert_eq!(player.output_pending(), late);
        drop(release);
        if late {
            player = within_five_seconds(|| player.late_output(Arc::clone(&session), &Default::default())).expect("the device answered");
        }
        assert!(!player.silent && !player.output_released(), "late: {late}");
        assert!(to_state.send(Cmd::Stop).is_ok(), "late: {late}: the state is there while the player is");
        drop(player);
        assert!(to_state.send(Cmd::Stop).is_err(), "late: {late}: the state went with the player, which waited for it");
    }
}

/// Each retry against a stuck audio system leaves its open running: only so many are left, and the
/// next one is not started until one of them ends.
#[test]
fn stuck_output_opens_are_bounded_and_the_next_starts_when_one_ends() {
    let session = Arc::new(Session::default());
    let stuck = StuckOpens::default();
    // Holds an open until `release` is dropped. `running` hears when it starts, and is
    // disconnected once the open is gone.
    let held_open = |tried: Tried| {
        let (release, held) = channel::<()>();
        let (alive, running) = channel::<()>();
        let player = Player::open_within(Arc::clone(&session), SHORT_LIMIT, &stuck, move || {
            let _ = alive.send(());
            let _ = held.recv();
            tried
        });
        (player, release, running)
    };
    let gone = |running: &Receiver<()>| running.try_recv() == Err(std::sync::mpsc::TryRecvError::Disconnected);

    // Every retry up to the bound starts its open, beside the ones already stuck.
    let mut releases = Vec::new();
    for _ in 0..MAX_STUCK_OPENS {
        let (_, release, running) = held_open(Tried::NoDevice);
        assert!(running.recv_timeout(std::time::Duration::from_secs(5)).is_ok(), "the open did not start");
        releases.push(release);
    }
    assert!(!stuck.has_room());

    // One more, replaced before there is room: it never starts, and keeps nothing.
    let (player, _release, running) = held_open(Tried::NoDevice);
    assert!(player.silent && player.output_pending() && !player.output_answered());
    assert!(!gone(&running), "the open waits with its player");
    drop(player);
    assert!(gone(&running), "and goes with it");

    // One more, kept: it starts when a stuck open ends, and counts while it runs.
    let closed = Arc::new(AtomicBool::new(false));
    let (tried, _rx, _gtx) = opened_output(&closed);
    let (player, release, running) = held_open(tried);
    assert!(player.output_pending() && !player.output_answered());
    assert_eq!(running.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty), "it starts before there is room");
    releases.pop();
    let started = within_five_seconds(|| {
        assert!(!player.output_answered(), "its own open is still held");
        running.try_recv().ok()
    });
    assert!(started.is_some() && !stuck.has_room(), "started when there was room, and counted");
    drop(release);
    let late = within_five_seconds(|| player.late_output(Arc::clone(&session), &Default::default()));
    assert_eq!(late.expect("the device that answered is handed over").device_name, "Slow Interface");
    assert!(within_five_seconds(|| stuck.has_room().then_some(())).is_some(), "the open that ended still counts");
}

#[test]
fn ordered_publications_retain_all_displaced_sessions_until_control_collects() {
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let initial = Arc::new(Session::default());
    let mut weak = vec![Arc::downgrade(&initial)];
    let mut st = AudioState::new(rx, test_shared(), initial, 48_000.0, gtx);
    for i in 0..20 {
        let session = Arc::new(Session::new(format!("edit {i}"), soundcraft_time::SampleRate::new(48_000).unwrap()));
        weak.push(Arc::downgrade(&session));
        assert!(side.publish_session(&tx, session, &StateGenerations::new(), None, &mut |_, read| read()));
        side.seal_publication();
        tx.send(Cmd::Locate(i)).unwrap();
    }
    st.fill(&mut [0.0; 256], 2);
    assert_eq!(weak.iter().filter(|w| w.strong_count() > 0).count(), 21);
    side.collect_garbage();
    assert_eq!(weak.iter().filter(|w| w.strong_count() > 0).count(), 1);
    assert_eq!(weak.last().unwrap().strong_count(), 1);
}

#[test]
fn adjacent_plain_publications_release_superseded_snapshots_on_control() {
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let initial = Arc::new(Session::default());
    let before = Arc::downgrade(&initial);
    let mut st = AudioState::new(rx, test_shared(), initial, 48_000.0, gtx);
    let mut previous = None::<std::sync::Weak<Session>>;
    for i in 0..20 {
        let session = Arc::new(Session::new(format!("edit {i}"), soundcraft_time::SampleRate::new(48_000).unwrap()));
        let weak = Arc::downgrade(&session);
        assert!(side.publish_session(&tx, session, &StateGenerations::new(), None, &mut |_, read| read()));
        if let Some(old) = previous.replace(weak) {
            assert_eq!(old.strong_count(), 0, "superseded before callback");
        }
    }
    st.fill(&mut [0.0; 256], 2);
    assert_eq!(before.strong_count(), 1);
    side.collect_garbage();
    assert_eq!(before.strong_count(), 0);
    assert_eq!(previous.unwrap().strong_count(), 1);
}

#[test]
fn rejected_publication_preserves_live_editor_and_shadow() {
    let (tx, rx) = channel();
    drop(rx);
    let mut side = Side::new(48_000.0, channel().1);
    let key = (TrackId(9), 0);
    let closed = Arc::new(Mutex::new(None));
    side.shadow.insert(key, ("clap:gone".into(), 2, true));
    side.editors.insert(key, Box::new(Watched(Arc::clone(&closed))));
    assert!(!side.publish_session(&tx, Arc::new(Session::default()), &StateGenerations::new(), None, &mut |_, read| read()));
    assert!(side.shadow.contains_key(&key));
    assert!(side.editors.contains_key(&key));
    assert!(closed.lock().unwrap().is_none());
}

pub(super) fn test_shared() -> Arc<Shared> {
    Arc::new(Shared {
        position: AtomicI64::new(0),
        playing: AtomicBool::new(false),
        ringing: AtomicBool::new(false),
        speed: AtomicU32::new(1000),
        meters: Mutex::new(MeterSnapshot::with_room()),
        event_start: AtomicI64::new(i64::MIN),
        output_latency: Default::default(),
        probe: Default::default(),
        one_device: AtomicBool::new(true),
        moved: Default::default(),
        heard: Default::default(),
        audition: Default::default(),
        preview: Default::default(),
        unplayable: Default::default(),
        held: Default::default(),
    })
}

#[test]
fn rate_replacement_and_plugin_removal_return_resources_in_publication() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(track).unwrap().mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 256], 2);
    assert!(side.shadow.get(&(track, 0)).unwrap().2);
    s.sample_rate = soundcraft_time::SampleRate::new(44_100).unwrap();
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 256], 2);
    assert_eq!(side.retained_resources(), (1, 0), "whole old mix remains control-owned");
    side.collect_garbage();
    assert_eq!(side.retained_resources(), (0, 0));
    s.track_mut(track).unwrap().mixer.inserts[0] = None;
    assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 256], 2);
    assert_eq!(side.retained_resources(), (0, 1));
    side.collect_garbage();
    assert_eq!(side.retained_resources(), (0, 0));
}

#[test]
fn silent_clock_applies_publication_before_following_transport() {
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut p = Player::silent_clock(test_shared(), tx, rx, 48_000, Arc::new(Mutex::new(Side::new(48_000.0, grx))), gtx);
    let s = Arc::new(Session::new("Published without device", soundcraft_time::SampleRate::new(48_000).unwrap()));
    p.update_session(Arc::clone(&s), &StateGenerations::new());
    p.play(1000, None, None);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while p.shared.position.load(Ordering::Relaxed) <= 1000 && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(p.shared.position.load(Ordering::Relaxed) > 1000);
    let (stop, thread) = p.clock.take().unwrap();
    stop.store(true, Ordering::Relaxed);
    thread.join().unwrap();
    let returned = p.returned.try_recv().unwrap();
    assert!(Arc::ptr_eq(&returned.session, &s));
}

#[test]
fn transport_does_not_overtake_a_contended_publication() {
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let initial = Arc::new(Session::default());
    let latest = Arc::new(Session::new("next", soundcraft_time::SampleRate::new(48_000).unwrap()));
    let shared = test_shared();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::clone(&initial), 48_000.0, gtx);
    assert!(side.publish_session(&tx, Arc::clone(&latest), &StateGenerations::new(), None, &mut |_, read| read()));
    let slot = side.last_publication().unwrap();
    let guard = slot.lock().unwrap();
    side.seal_publication();
    tx.send(Cmd::Locate(9876)).unwrap();
    st.fill(&mut [0.0; 256], 2);
    assert!(Arc::ptr_eq(&st.session, &initial));
    assert_ne!(shared.position.load(Ordering::Relaxed), 9876);
    drop(guard);
    drop(slot);
    st.fill(&mut [0.0; 256], 2);
    assert!(Arc::ptr_eq(&st.session, &latest));
    assert_eq!(shared.position.load(Ordering::Relaxed), 9876);
}

#[test]
fn a_new_instrument_keeps_its_audition_during_publication_contention_and_honors_cuts() {
    use soundcraft_mix::{Audition, AuditionEvent};
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    for cut in [false, true] {
        let (tx, rx) = channel();
        let (gtx, grx) = channel();
        let mut side = Side::new(48_000.0, grx);
        let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("subtractive_synth"));
        assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
        let slot = side.last_publication().unwrap();
        let guard = slot.lock().unwrap();
        assert!(st.shared.audition.push(Audition { track: t, event: AuditionEvent::On { note: 60, velocity: 100 } }));
        if cut {
            side.seal_publication();
            tx.send(Cmd::CutAuditions(st.shared.audition.cut())).unwrap();
            tx.send(Cmd::Stop).unwrap();
        }
        assert!(!heard(&mut st, 4), "an uninstalled instrument cannot sound yet");
        drop(guard);
        drop(slot);
        assert_eq!(heard(&mut st, 4), !cut, "an accepted note survives a contended publication, unless cut");
    }
}

#[test]
fn a_same_width_layout_replacement_does_not_play_pcm_rendered_for_the_previous_layout() {
    use soundcraft_model::{ChannelFormat, Clip, SourceAudio, SourceId, TrackKind};
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut old = Session::default();
    old.outputs[0].format = ChannelFormat::Atmos712;
    old.edit.click = false;
    let t = old.add_track(TrackKind::Audio, ChannelFormat::Atmos712, None);
    let source = SourceId(5);
    old.pool.insert(
        source,
        Arc::new(SourceAudio::new(craft_audio::AudioBuffer {
            sample_rate: 48_000,
            channels: vec![vec![0.4; 4096]; ChannelFormat::Atmos712.channels()],
        })),
    );
    let id = old.new_clip_id();
    old.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "old layout", source, 0, 0, 4096));
    let mut st = AudioState::new(rx, test_shared(), Arc::new(old), 44_100.0, gtx);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = [0.0; 2 * 436];
    st.fill(&mut out, 2);
    assert!(st.pending_len > 0);
    assert!(out.iter().any(|x| x.abs() > 0.1));
    let mut new = Session::default();
    new.outputs[0].format = ChannelFormat::Atmos514;
    new.edit.click = false;
    assert_eq!(new.main_format().channels(), ChannelFormat::Atmos712.channels());
    assert!(side.publish_session(&tx, Arc::new(new), &StateGenerations::new(), None, &mut |_, read| read()));
    let mut after = [1.0; 32];
    st.fill(&mut after, 2);
    assert!(after.iter().all(|v| v.abs() < 1e-6), "unread old-layout audio: {after:?}");
}

#[test]
fn multiple_ordered_publications_confirm_the_midi_pass_before_one_final_sync() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let (mut st, tx, feed, mut s, _) = keyboard_session();
    let mut side = Side::new(48_000.0, channel().1);
    feed.set_clock(1_000);
    tx.send(Cmd::Recording(true, 0)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    st.fill(&mut [0.0; 2048], 2);
    for _ in 0..3 {
        s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        side.seal_publication();
    }
    feed.set_clock(2_000);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(5_000);
    let pass = feed.end_pass();
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Recording(false, pass)).unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let checked = Arc::clone(&calls);
    let observed = Arc::clone(&feed);
    st.before_publication_sync = Some(Box::new(move || {
        assert!(observed.captured(pass), "confirmation precedes structural sync");
        checked.fetch_add(1, Ordering::Relaxed);
    }));
    st.fill(&mut [0.0; 2048], 2);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(st.session.tracks.len(), s.tracks.len());
    let mut captured = Vec::new();
    feed.take_recorded(&mut captured);
    assert!(captured.iter().any(|event| event.status == 0x90 && event.data1 == 60));
}

#[test]
fn publication_keeps_band_auditions_with_their_session_and_through_a_rate_change() {
    use soundcraft_mix::BandAudition;
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    let mut a = [None; soundcraft_mix::MAX_AUDITIONS];
    a[0] = Some(BandAudition { track: TrackId(1), slot: 2, band: 3.0 });
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), Some(a), &mut |_, read| read()));
    s.name = "plain following edit".into();
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 256], 2);
    assert_eq!(st.mix.auditions(), a);
    s.sample_rate = soundcraft_time::SampleRate::new(44_100).unwrap();
    assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 256], 2);
    assert_eq!(st.mix.auditions(), a);
    side.seal_publication();
    tx.send(Cmd::Auditions([None; soundcraft_mix::MAX_AUDITIONS])).unwrap();
    st.fill(&mut [0.0; 256], 2);
    assert_eq!(st.mix.auditions(), [None; soundcraft_mix::MAX_AUDITIONS]);
}

#[test]
fn sealing_for_transport_does_not_reclaim_before_the_command_is_sent() {
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let initial = Arc::new(Session::default());
    let old = Arc::downgrade(&initial);
    let mut st = AudioState::new(rx, test_shared(), initial, 48_000.0, gtx);
    assert!(side.publish_session(&tx, Arc::new(Session::default()), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 256], 2);
    assert_eq!(old.strong_count(), 1);
    // Stop and end_recording both seal before sending: no resource destructor
    // should run at that barrier, even if an envelope is ready to reclaim.
    side.seal_publication();
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Recording(false, 0)).unwrap();
    assert_eq!(old.strong_count(), 1, "transport admission reclaimed the envelope");
    st.fill(&mut [0.0; 256], 2);
    side.collect_garbage();
    assert_eq!(old.strong_count(), 0, "idle collection owns reclamation");
}

/// The first move of a knob, then the plugin is taken out, or replaced by a preset, and Undo brings it back: made from
/// settings that hold the moved value. The next Undo takes the move back, and the plugin has the value it had before.
#[test]
fn a_first_move_undone_after_the_plugin_was_taken_out_and_back_goes_back_to_its_own_value() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let (own, moved) = (gain_state(0.5), gain_state(1.5));
    let mut seen = Vec::new();
    for preset in [false, true] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let gens = StateGenerations::from([((t, 0), 1)]);
        let mut ins = Insert::new("clap:org.soundcraft.test.gain");
        ins.set_state_bytes(&own);
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        let ((tx, rx), (gtx, grx)) = (channel(), channel());
        let mut side = Side::new(48_000.0, grx);
        let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
        let block = |st: &mut AudioState| (0..2).for_each(|_| st.fill(&mut [0.0; 2 * BLOCK], 2));
        side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read());
        tx.send(Cmd::Play { from: 0, end: None, looped: None, id: 0 }).unwrap();
        block(&mut st);
        s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert("7".into(), 1.5);
        side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read());
        block(&mut st);
        assert_eq!(side.capture_states(), [(t, 0, moved.clone())], "moved");
        // The window stores the settings of a plugin that is about to go.
        s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().set_state_bytes(&moved);
        let (mut without, mut other) = (s.clone(), gens.clone());
        if preset {
            without.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().set_state_bytes(&gain_state(1.0));
            other.insert((t, 0), 2);
        } else {
            without.track_mut(t).unwrap().mixer.inserts[0] = None;
        }
        side.publish_session(&tx, Arc::new(without), &other, None, &mut |_, read| read());
        block(&mut st);
        side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read());
        block(&mut st);
        assert_eq!(side.capture_states(), [(t, 0, moved.clone())], "back");
        // As the window does on Undo.
        s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params.clear();
        tx.send(Cmd::GiveOwn(t, 0, "7")).unwrap();
        side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read());
        block(&mut st);
        seen.push(side.capture_states() == [(t, 0, own.clone())]);
    }
    assert_eq!(seen, [true, true], "has its own value (taken out and back, preset and back)");
}

/// A player lives through many songs: what it keeps of the plugins that went has a limit, and the
/// one that went last is still there.
#[test]
fn the_values_of_plugins_that_went_do_not_pile_up() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut ins = Insert::new("clap:org.soundcraft.test.gain");
    ins.set_state_bytes(&gain_state(0.5));
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    let (tx, _rx) = channel();
    let mut side = Side::new(48_000.0, channel().1);
    side.publish_session(&tx, Arc::new(s), &StateGenerations::default(), None, &mut |_, read| read());
    let values = Arc::clone(&side.values[&(t, 0)]);
    let mut kept = 0;
    for generation in 0..3000 {
        side.shadow.insert((t, 0), ("clap:org.soundcraft.test.gain".into(), 2, true));
        side.values.insert((t, 0), Arc::clone(&values));
        side.made_for.insert((t, 0), generation);
        side.forget((t, 0));
        assert!(side.own_before.has((t, 0, generation)));
        kept = kept.max(side.own_before.len());
    }
    assert!(kept < 3000 && !side.own_before.has((t, 0, 0)));
}

/// Undo of a knob's first move while the output device is gone: nothing plays there to take the value
/// back, so the plugin of the next player gets it.
#[test]
fn a_first_move_undone_while_the_device_is_gone_goes_back_on_the_next_one() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let (own, moved) = (gain_state(0.5), gain_state(1.5));
    for undone in [true, false] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let gens = StateGenerations::from([((t, 0), 1)]);
        let mut ins = Insert::new("clap:org.soundcraft.test.gain");
        ins.set_state_bytes(&own);
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        let insert = |s: &mut Session, f: &dyn Fn(&mut Insert)| f(s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap());
        let (tried, _rx, _gtx) = opened_output(&Arc::new(AtomicBool::new(false)));
        let first = Player::on(tried, &Arc::new(s.clone())).started(Arc::new(s.clone()), &gens);
        insert(&mut s, &|i| i.set_state_bytes(&moved));
        insert(&mut s, &|i| i.params.extend([("7".into(), 1.5)]));
        first.update_session(Arc::new(s.clone()), &gens);
        first.fault.gone.store(true, Ordering::Relaxed);
        // As the window does on Undo, and on the Redo after it.
        let stored = s.track(t).unwrap().mixer.inserts[0].as_ref().unwrap().params.clone();
        insert(&mut s, &|i| i.params.clear());
        first.give_own_param(t, 0, "7");
        if !undone {
            insert(&mut s, &|i| i.params.clone_from(&stored));
        }

        let (tried, rx, gtx) = opened_output(&Arc::new(AtomicBool::new(false)));
        let next = Player::on(tried, &Arc::new(s.clone())).started_after(first.own_values(), Arc::new(s.clone()), &gens);
        drop(first);
        let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
        next.tx.send(Cmd::Play { from: 0, end: None, looped: None, id: 0 }).unwrap();
        (0..2).for_each(|_| st.fill(&mut [0.0; 2 * BLOCK], 2));
        let expected = if undone { &own } else { &moved };
        assert_eq!(next.side().capture_states(), [(t, 0, expected.clone())], "undone: {undone}");
    }
}

/// Automation moved a knob nothing else set, and the audio device opened again: once the automation is
/// cleared, the plugin has its own value, not the last automated one its settings hold by then.
#[test]
fn a_plugin_made_again_has_its_own_value_once_the_automation_is_cleared() {
    use soundcraft_model::{AutoParam, AutomationLane, ChannelFormat, Insert, TrackKind};
    clap_fixture::fixture_dir();
    let (own, moved) = (gain_state(0.5), gain_state(1.5));
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let gens = StateGenerations::from([((t, 0), 1)]);
    let mut ins = Insert::new("clap:org.soundcraft.test.gain");
    ins.set_state_bytes(&own);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    let mut lane = AutomationLane::new(AutoParam::Plugin { slot: 0, param: "7".into() });
    lane.set_point(0, 1.5);
    s.track_mut(t).unwrap().automation = vec![lane];
    let open = |before: OwnValues, s: &Session| {
        let ((tx, rx), (gtx, grx)) = (channel(), channel());
        let mut side = Side::new(48_000.0, grx);
        side.own_before = before;
        side.publish_session(&tx, Arc::new(s.clone()), &gens, None, &mut |_, read| read());
        tx.send(Cmd::Play { from: 0, end: None, looped: None, id: 0 }).unwrap();
        (tx, side, AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx))
    };
    let block = |st: &mut AudioState| (0..2).for_each(|_| st.fill(&mut [0.0; 2 * BLOCK], 2));
    let (_tx, mut side, mut st) = open(OwnValues::default(), &s);
    block(&mut st);
    assert_eq!(side.capture_states(), [(t, 0, moved.clone())], "automation moves it");
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().set_state_bytes(&moved);
    let (tx, mut side, mut st) = open(side.own_values(), &s);
    block(&mut st);
    s.track_mut(t).unwrap().automation.clear();
    side.publish_session(&tx, Arc::new(s), &gens, None, &mut |_, read| read());
    block(&mut st);
    assert_eq!(side.capture_states(), [(t, 0, own)], "cleared");
}

/// Core Audio can report a rate switch only after the stream that caused it is listening for it,
/// which then ends that stream ("Device sample rate changed", seen on a Fireface UFX, BlackHole and
/// the built-in speakers). There, a device that runs at another rate is switched by a throwaway
/// stream first, and its late report is waited for, so the stream that plays opens with no switch.
#[test]
fn a_rate_switch_settles_on_a_throwaway_stream_before_the_stream_that_plays() {
    use std::time::{Duration, Instant};
    // Already at the rate, or a rate that cannot be read: nothing is built.
    let mut built = 0;
    assert!(!settle_rate_switch(
        "macos",
        || Some(48_000),
        48_000,
        |_, _| {
            built += 1;
            Some(())
        },
        Duration::from_secs(5)
    ));
    assert!(!settle_rate_switch(
        "macos",
        || None,
        48_000,
        |_, _| {
            built += 1;
            Some(())
        },
        Duration::from_secs(5)
    ));
    assert_eq!(built, 0);
    // At another rate: the throwaway is built, and its late report ends the wait early.
    let start = Instant::now();
    let switched = settle_rate_switch(
        "macos",
        || Some(44_100),
        48_000,
        |_, report| {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                let _ = report.send(());
            });
            Some(())
        },
        Duration::from_secs(5),
    );
    assert!(switched);
    assert!(start.elapsed() < Duration::from_secs(2), "waited {:?} after the report", start.elapsed());
    // No report comes (the throwaway keeps its sender): the wait ends after its limit.
    let start = Instant::now();
    assert!(settle_rate_switch("macos", || Some(44_100), 48_000, |_, report| Some(report), Duration::from_millis(100)));
    assert!(start.elapsed() >= Duration::from_millis(100));
    // A throwaway that will not build at all switched nothing.
    assert!(!settle_rate_switch("macos", || Some(44_100), 48_000, |_, _| None::<()>, Duration::from_secs(5)));
    // The throwaway is built at the device's own buffer first, which sets no buffer size on the
    // device (so the size it ran at can still be read). cpal switches a Core Audio device's rate
    // before it sets the buffer size, so if that one is refused, one at the chosen buffer size
    // takes the report, and is waited for.
    let mut tried = Vec::new();
    let start = Instant::now();
    let switched = settle_rate_switch(
        "macos",
        || Some(44_100),
        48_000,
        |device_buffer, report| {
            tried.push(device_buffer);
            (!device_buffer).then_some(report)
        },
        Duration::from_millis(100),
    );
    assert!(switched);
    assert_eq!(tried, [true, false], "the device's buffer first, then the chosen one");
    assert!(start.elapsed() >= Duration::from_millis(100), "the second throwaway's report is waited for");
    // The device's buffer builds: no throwaway at the chosen size.
    let mut tried = Vec::new();
    assert!(settle_rate_switch(
        "macos",
        || Some(44_100),
        48_000,
        |device_buffer, report| {
            tried.push(device_buffer);
            Some(report)
        },
        Duration::ZERO
    ));
    assert_eq!(tried, [true]);
}

/// A reopen after a device reset asks for the rate the device runs at now (another application
/// may have set it), with no chosen rate. Even on an interface that offers its rates only at full
/// width, the pick is then that rate, so the rate-switch settle finds the device already there and
/// builds nothing; the chosen rate would switch it back.
#[test]
fn a_reopen_after_a_reset_keeps_the_present_rate_and_switches_nothing() {
    use std::time::Duration;
    let ufx = [range(30, 44_100, 192_000, cpal::SampleFormat::F32)];
    // A normal open: the chosen rate first, which on this device is a rate to switch to.
    assert_eq!(requested_rates(Some(48_000), 96_000), [48_000, 96_000]);
    let normal = requested_rates(Some(48_000), 96_000);
    assert_eq!(pick_wider_output_config(&ufx, &normal).unwrap().0.sample_rate, 48_000);
    // After a reset: only the present rate (no chosen rate, the present one as the session's).
    let rates = requested_rates(None, 96_000);
    assert_eq!(rates, [96_000]);
    let picked = pick_output_config(&ufx, &rates, 30).or_else(|| pick_wider_output_config(&ufx, &rates)).unwrap();
    assert_eq!((picked.0.sample_rate, picked.0.channels), (96_000, 30));
    let mut built = 0;
    let switched = settle_rate_switch(
        "macos",
        || Some(96_000),
        picked.0.sample_rate,
        |_, report| {
            built += 1;
            Some(report)
        },
        Duration::ZERO,
    );
    assert!(!switched);
    assert_eq!(built, 0, "a device already at the present rate gets no throwaway");
}

/// Only Core Audio reports a device's own rate switch late (see `settle_rate_switch`). WASAPI
/// shared mode and ALSA send no such report, so a settle there would wait its whole
/// budget on the UI thread for nothing and build an extra stream. The host is passed as a value, so
/// this runs every host's case on whichever system runs the tests.
#[test]
fn a_rate_switch_reads_and_builds_nothing_off_core_audio() {
    use std::cell::Cell;
    use std::time::Duration;
    let settle = |os: &str| {
        let (read, built) = (Cell::new(0), Cell::new(0));
        let switched = settle_rate_switch(
            os,
            || {
                read.set(read.get() + 1);
                Some(44_100)
            },
            48_000,
            |_, report| {
                built.set(built.get() + 1);
                Some(report)
            },
            Duration::ZERO,
        );
        (switched, read.get(), built.get())
    };
    // The same device at another rate: Core Audio switches it on a throwaway stream...
    assert_eq!(settle("macos"), (true, 1, 1));
    // ...and every other host neither reads its rate nor builds a stream.
    for os in ["windows", "linux", "freebsd", "android"] {
        assert_eq!(settle(os), (false, 0, 0), "{os} must not settle a rate switch");
    }
}

#[test]
fn coalesced_send_validation_follows_the_snapshot_until_control_reclaims_it() {
    use soundcraft_model::{AutoParam, AutomationLane, ChannelFormat, TrackKind};
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let initial = Arc::new(Session::default());
    let mut st = AudioState::new(rx, test_shared(), Arc::clone(&initial), 48_000.0, gtx);
    let mut edited = Session::default();
    let t = edited.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut pan = AutomationLane::new(AutoParam::SendPan(0));
    pan.points.push(soundcraft_model::AutomationPoint { at: 0, value: 0.5 });
    edited.track_mut(t).unwrap().automation.push(pan);
    let latest = Arc::new(edited);
    let weak = Arc::downgrade(&latest);
    let gens = StateGenerations::new();
    assert!(side.publish_session(&tx, Arc::clone(&initial), &gens, None, &mut |_, read| read()));
    assert!(side.publish_session(&tx, latest, &gens, None, &mut |_, read| read()));
    st.fill(&mut [0.0; 256], 2);
    assert!(st.session.is_prepared());
    assert!(Arc::ptr_eq(&st.session, &weak.upgrade().unwrap()));
    assert!(side.publish_session(&tx, initial, &gens, None, &mut |_, read| read()));
    st.fill(&mut [0.0; 256], 2);
    assert!(!st.session.is_prepared());
    assert_eq!(weak.strong_count(), 1, "old snapshot and index must survive the callback");
    side.collect_garbage();
    assert_eq!(weak.strong_count(), 0);
}

/// Freezing a track makes no new plugin, so it can be sent along with an edit that still waits.
#[test]
fn a_freeze_that_joins_a_waiting_edit_is_noted() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let (tx, _rx) = channel();
    let mut side = Side::new(48_000.0, channel().1);
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    let waiting = side.last_publication().unwrap();
    s.track_mut(t).unwrap().frozen = true;
    assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
    assert!(Arc::ptr_eq(&waiting, &side.last_publication().unwrap()), "they go as one");
    assert!(side.frozen.contains(&t));
}

/// Edits that change the session's structure while it plays bring along what the audio thread needs for them, so that
/// it makes no strip, plugin, bus or processing order itself, and what it no longer needs goes back.
#[test]
fn structural_edits_during_playback_use_parts_made_ahead() {
    use soundcraft_model::{ChannelFormat, Clip, Insert, OutputPath, Route, SendSlot, SourceAudio, SourceId, TrackKind};
    type Edit = (&'static str, fn(&mut Session));
    clap_fixture::fixture_dir();
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx).with_device_channels(4);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    st.set_hardware_channels(4);
    let mut s = Session::default();
    for _ in 0..2 {
        s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    }
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 48_000]; 2] };
    s.pool.insert(SourceId(908), Arc::new(SourceAudio::new(audio)));
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 480_000]] };
    s.pool.insert(SourceId(905), Arc::new(SourceAudio::new(audio)));
    let edits: [Edit; 27] = [
        ("open", |_| {}),
        ("a plugin", |s| s.tracks[0].mixer.inserts[1] = Some(Insert::new("compressor"))),
        ("another plugin in its place", |s| s.tracks[0].mixer.inserts[1] = Some(Insert::new("eq_7band"))),
        ("a clip with a gain, an EQ and a compressor", |s| {
            let clip = s.new_clip_id();
            s.tracks[0].playlist_mut().unwrap().clips.push(Clip::audio(clip, "x", SourceId(905), 0, 0, 480_000));
            for param in ["gain", "eq.output_gain", "comp.threshold"] {
                s.edit.values.insert(format!("clip_fx.{}.{param}", clip.0), -3.0);
            }
        }),
        ("a wider track", |s| s.tracks[0].format = ChannelFormat::Stereo),
        ("a narrower one", |s| s.tracks[0].format = ChannelFormat::Mono),
        ("no EQ on the clip", |s| s.edit.values.retain(|k, _| !k.contains(".eq."))),
        ("no clip effects", |s| s.edit.values.clear()),
        ("a hosted plugin", |s| s.tracks[1].mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"))),
        ("no plugins", |s| s.tracks.iter_mut().for_each(|t| t.mixer.inserts.iter_mut().for_each(|i| *i = None))),
        ("a bus, a send and an aux", |s| {
            let bus = s.add_bus("fx", ChannelFormat::Stereo);
            s.tracks[0].mixer.sends[0] = Some(SendSlot::new(Route::Bus(bus)));
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
            s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        }),
        ("sends to the main mix", |s| s.tracks.iter_mut().for_each(|t| t.mixer.sends[1] = Some(SendSlot::new(Route::Main)))),
        ("an output path and a send to it", |s| {
            s.outputs.push(OutputPath { name: "Cue".into(), first_channel: 2, format: ChannelFormat::Stereo });
            s.tracks[0].mixer.sends[2] = Some(SendSlot::new(Route::Hardware("Cue".into())));
        }),
        ("a send in another slot", |s| s.tracks[1].mixer.sends.swap(1, 3)),
        ("fewer sends", |s| s.tracks[0].mixer.sends.truncate(1)),
        ("a wider bus", |s| s.busses[0].format = ChannelFormat::Surround51),
        ("a frozen aux", |s| {
            let aux = s.tracks.last().unwrap().id;
            soundcraft_mix::set_frozen_source(s, aux, Some(SourceId(908)));
        }),
        ("a fader move while it is frozen", |s| s.tracks[0].mixer.volume_db = -6.0),
        ("no longer frozen", |s| {
            let aux = s.tracks.last().unwrap().id;
            soundcraft_mix::set_frozen_source(s, aux, None);
        }),
        ("an instrument", |s| {
            let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
            s.track_mut(t).unwrap().instrument = Some(Insert::new("subtractive_synth"));
        }),
        ("a sampler in its place", |s| {
            let mut sampler = Insert::new("sampler");
            sampler.sample = Some(SourceId(905));
            s.tracks.last_mut().unwrap().instrument = Some(sampler);
        }),
        ("another sample", |s| s.tracks.last_mut().unwrap().instrument.as_mut().unwrap().sample = Some(SourceId(908))),
        ("the LFE low-pass", |s| {
            s.edit.values.insert(soundcraft_mix::LFE_LOWPASS_KEY.into(), 100.0);
        }),
        ("another main format", |s| s.outputs[0].format = ChannelFormat::Surround51),
        ("the main format back", |s| s.outputs[0].format = ChannelFormat::Stereo),
        ("more tracks than there was room for", |s| {
            for _ in 0..100 {
                s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            }
        }),
        ("most tracks and the bus gone", |s| {
            s.tracks.truncate(1);
            s.busses.clear();
        }),
    ];
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    for (what, edit) in edits {
        edit(&mut s);
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        st.fill(&mut [0.0; 4096], 4);
        assert_eq!(st.mix.parts_made_here(), 0, "{what}");
        assert_eq!(st.made_here, 0, "{what}: the output's buffers");
        assert_eq!(st.shared.meters.lock().unwrap().tracks.len(), s.tracks.len(), "{what}: a meter for each track");
    }
    // Several edits the callback finds at once.
    for i in 0..5 {
        s.tracks[0].mixer.inserts[i] = Some(Insert::new("compressor"));
        s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    }
    st.fill(&mut [0.0; 4096], 4);
    assert_eq!(st.mix.parts_made_here(), 0, "edits in a row");
    // The low-pass for a track that waits in a publication of its own, off again before the callback sees it.
    for hz in [0.0, 100.0, 0.0] {
        s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        s.edit.values.insert(soundcraft_mix::LFE_LOWPASS_KEY.into(), hz);
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        side.seal_publication();
    }
    st.fill(&mut [0.0; 4096], 4);
    s.edit.values.insert(soundcraft_mix::LFE_LOWPASS_KEY.into(), 100.0);
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 4096], 4);
    assert_eq!(st.mix.parts_made_here(), 0, "the LFE low-pass right after a new track");
    // Another sample rate: a new engine, and parts for it, also for a wider main mix and clip effects.
    s.tracks[0].playlist_mut().unwrap().clips.iter().for_each(|c| {
        s.edit.values.insert(format!("clip_fx.{}.eq.output_gain", c.id.0), -3.0);
    });
    s.outputs[0].format = ChannelFormat::Surround51;
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 4096], 4);
    let wide = st.mix.main_meter.peaks.len();
    s.sample_rate = soundcraft_time::SampleRate::HZ_44100;
    assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 4096], 4);
    assert_eq!((st.mix.parts_made_here(), st.made_here), (0, 0), "another sample rate");
    assert!(wide > 2);
    assert_eq!(st.mix.main_meter.peaks.len(), wide);
}

/// The UI reads the meters while a track comes and another goes: the snapshot gets what was made ahead for it a little
/// later, not a copy made on the audio thread.
#[test]
fn meters_the_ui_holds_get_the_entries_made_ahead_later() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let shared = test_shared();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    let gone = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 2048], 2);
    s.tracks.clear();
    let new = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
    let held = shared.meters.lock().unwrap();
    st.fill(&mut [0.0; 2048], 2);
    assert!(held.tracks.contains_key(&gone) && !held.tracks.contains_key(&new));
    drop(held);
    st.forget_meters();
    let shown = shared.meters.lock().unwrap();
    assert!(!shown.tracks.contains_key(&gone) && shown.tracks.contains_key(&new));
}

/// Two edits in one callback: the last one's slot has room for every plugin that goes, also those the first took out.
#[test]
fn the_last_of_two_edits_has_room_for_the_plugins_of_both() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut send = |s: &Session| {
        // As with a transport command in between, or the second would take the place of the first.
        side.seal_publication();
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        side.publications.last().cloned().unwrap()
    };
    s.tracks[0].mixer.inserts.iter_mut().for_each(|i| *i = Some(Insert::new("compressor")));
    send(&s);
    st.fill(&mut [0.0; 2048], 2);
    s.tracks[0].mixer.inserts.iter_mut().for_each(|i| *i = None);
    send(&s);
    s.tracks[0].mixer.inserts[0] = Some(Insert::new("eq_7band"));
    let last = send(&s);
    let room = last.lock().unwrap().synced_retired.capacity();
    st.fill(&mut [0.0; 2048], 2);
    let went = last.lock().unwrap().synced_retired.len();
    assert!(went > 1 && went <= room, "{went} plugins in a list for {room}");
}

/// The meters of the opening session's tracks are made ahead too, not at the first block that plays.
#[test]
fn a_new_player_has_meters_for_the_opening_session() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let p = Player::new(Arc::new(s));
    let has_it = || p.shared.meters.lock().unwrap().tracks.contains_key(&track);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !has_it() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(has_it());
}

/// Two edits and a Stop while the UI reads the meters: none of them waits, and the tracks get the entries made for them.
#[test]
fn meters_of_two_edits_all_arrive_once_the_ui_lets_go() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let shared = test_shared();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    let gone = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    st.fill(&mut [0.0; 2048], 2);
    s.tracks.clear();
    let first = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    let waiting = side.last_publication().unwrap();
    let held = shared.meters.lock().unwrap();
    st.fill(&mut [0.0; 2048], 2);
    let second = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
    tx.send(Cmd::Stop).unwrap();
    st.fill(&mut [0.0; 2048], 2);
    assert!(st.session.track(second).is_some() && !shared.playing.load(Ordering::Relaxed));
    drop(held);
    {
        // The entries are in a slot that is in use just now: none are made here in the meantime.
        let _slot = waiting.lock().unwrap();
        st.fill(&mut [0.0; 2048], 2);
        assert!(!shared.meters.lock().unwrap().tracks.contains_key(&first));
    }
    let made = waiting.lock().unwrap().meters[1][&first].peaks.as_ptr();
    st.fill(&mut [0.0; 2048], 2);
    let shown = shared.meters.lock().unwrap();
    assert!(!shown.tracks.contains_key(&gone) && shown.tracks.contains_key(&second));
    assert_eq!(shown.tracks[&first].peaks.as_ptr(), made, "the entry made ahead, not a copy");
}

/// Edits that no callback takes, as with a device that stands still, don't pile up: the last one goes, with parts for
/// what the engine has.
#[test]
fn edits_that_wait_take_each_others_place() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let shared = test_shared();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    let gone = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.tracks[0].mixer.inserts[0] = Some(Insert::new("compressor"));
    let mut send = |s: &Session| {
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        side.publications.len()
    };
    send(&s);
    st.fill(&mut [0.0; 2048], 2);
    let had = send(&s);
    for i in 0..40 {
        if i % 2 == 0 {
            s.tracks.clear();
        }
        s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        s.tracks[0].mixer.inserts[1] = Some(Insert::new("eq_7band"));
        assert_eq!(send(&s), had);
    }
    st.fill(&mut [0.0; 2048], 2);
    assert_eq!(st.mix.parts_made_here(), 0);
    let shown = shared.meters.lock().unwrap();
    assert!(!shown.tracks.contains_key(&gone) && s.tracks.iter().all(|t| shown.tracks.contains_key(&t.id)));
    assert_eq!(shown.tracks.len(), s.tracks.len());
}

/// A track that has an entry already keeps one, and the other goes back instead of being freed here.
#[test]
fn a_meter_entry_there_already_is_handed_back() {
    let (id, entry) = (TrackId(7), || HashMap::from([(TrackId(7), Default::default())]));
    let mut shown = MeterSnapshot { tracks: entry(), ..Default::default() };
    let mut new = entry();
    shown.expect(&mut new);
    assert!(shown.tracks.contains_key(&id) && new.contains_key(&id));
}

/// The engine refuses offers beyond those it keeps, with their larger tables: the next edit brings them again.
#[test]
fn larger_tables_of_a_refused_offer_come_again() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    let mut add = |tracks: usize| {
        for _ in 0..tracks {
            s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        }
        side.seal_publication();
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        s.tracks.len()
    };
    for _ in 0..soundcraft_mix::MAX_OFFERS {
        add(1);
    }
    add(100);
    st.fill(&mut [0.0; 2048], 2);
    let tracks = add(1);
    st.fill(&mut [0.0; 2048], 2);
    assert!(st.mix.meters.capacity() >= 2 * tracks, "{} for {tracks} tracks", st.mix.meters.capacity());
}

/// The LFE low-pass finds its room also where the engine and what the control thread thinks of it can differ.
#[test]
fn the_lfe_low_pass_always_finds_its_room() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    for _ in 0..3 {
        s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    }
    s.tracks[0].mixer.sends.clear();
    let mut send = |s: &mut Session, hz: f64| {
        s.edit.values.insert(soundcraft_mix::LFE_LOWPASS_KEY.into(), hz);
        side.seal_publication();
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    };
    send(&mut s, 0.0);
    st.fill(&mut [0.0; 2048], 2);
    // A track goes and comes back, at the same width and at another, before the callback sees it. The first has no sends.
    let all = s.tracks.clone();
    s.tracks.truncate(1);
    send(&mut s, 0.0);
    s.tracks = all;
    s.tracks[2].format = ChannelFormat::Mono;
    send(&mut s, 100.0);
    st.fill(&mut [0.0; 2048], 2);
    assert_eq!(st.mix.parts_made_here(), 0, "tracks that came back");
    // Switched on in an offer the engine refuses, off again in the last one.
    send(&mut s, 0.0);
    s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    for _ in 0..soundcraft_mix::MAX_OFFERS {
        s.tracks.swap(0, 1);
        send(&mut s, 0.0);
    }
    for hz in [100.0, 0.0] {
        s.tracks.swap(0, 1);
        send(&mut s, hz);
    }
    st.fill(&mut [0.0; 2048], 2);
    let made = st.mix.parts_made_here();
    send(&mut s, 100.0);
    st.fill(&mut [0.0; 2048], 2);
    assert_eq!(st.mix.parts_made_here(), made, "after a refused offer");
}

/// The slot is in use just when the retired plugins should go back in it: the next edit takes them, and its own too.
#[test]
fn plugins_that_could_not_be_handed_back_go_with_the_next_edit() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.tracks[0].mixer.inserts[0] = Some(Insert::new("compressor"));
    s.tracks[0].mixer.inserts[1] = Some(Insert::new("eq_7band"));
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 2048], 2);
    s.tracks[0].mixer.inserts[0] = None;
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    let busy = side.last_publication().unwrap();
    st.before_publication_sync = Some(Box::new(move || std::mem::forget(busy.lock())));
    st.fill(&mut [0.0; 2048], 2);
    st.before_publication_sync = None;
    s.tracks[0].mixer.inserts[1] = None;
    assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
    st.fill(&mut [0.0; 2048], 2);
    let last = side.last_publication().unwrap();
    let last = last.lock().unwrap();
    assert_eq!((last.left_retired.len(), last.synced_retired.len()), (1, 1));
}

/// Half a second of a loud tone through `inserts` (an id and its parameters each), playing.
fn tone_through(inserts: &[(&str, &[(&str, f32)])]) -> (AudioState, Sender<Cmd>) {
    use soundcraft_model::{ChannelFormat, Insert};
    let tone: Vec<f32> = (0..24_000).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin()).collect();
    audio_output_state_with(ChannelFormat::Stereo, vec![tone.clone(), tone], |s| {
        for (slot, (id, params)) in s.tracks[0].mixer.inserts.iter_mut().zip(inserts) {
            let mut insert = Insert::new(*id);
            for (name, value) in *params {
                insert.params.insert((*name).into(), *value);
            }
            *slot = Some(insert);
        }
    })
}

/// The loudest sample of each of the next `count` tenths of a second.
fn tenths(st: &mut AudioState, count: usize) -> Vec<f32> {
    (0..count)
        .map(|_| {
            let mut out = vec![0.0f32; 9_600];
            out.chunks_mut(960).for_each(|c| st.fill(c, 2));
            out.iter().fold(0.0f32, |m, x| m.max(x.abs()))
        })
        .collect()
}

const PLATE: &[(&str, &[(&str, f32)])] = &[("plate_reverb", &[("mix", 100.0)])];

#[test]
fn a_reverb_rings_out_after_a_stop_and_then_the_engine_rests() {
    let (mut st, tx) = tone_through(PLATE);
    let playing = tenths(&mut st, 3);
    tx.send(Cmd::Stop).unwrap();
    let tail = tenths(&mut st, 5);
    assert!(tail[0] > 0.3 * playing[2], "the tail goes on: {playing:?} then {tail:?}");
    assert!(tail[4] < tail[0], "and dies away: {tail:?}");
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 14_400, "the playhead stands still");
    assert!(!st.shared.playing.load(Ordering::Relaxed));
    let rest = tenths(&mut st, 320);
    assert!(rest[300..].iter().all(|x| *x == 0.0));
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    assert_eq!(tenths(&mut st, 3), second_pass(), "nothing of it is left in the next pass");
}

#[test]
fn playing_while_a_tail_rings_starts_without_it() {
    let (mut st, tx) = tone_through(PLATE);
    tenths(&mut st, 3);
    tx.send(Cmd::Stop).unwrap();
    tenths(&mut st, 1);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    assert_eq!(tenths(&mut st, 3), second_pass());
}

/// What a second pass through [`PLATE`] sounds like when the first one's tail was cut.
fn second_pass() -> Vec<f32> {
    let (mut st, tx) = tone_through(PLATE);
    tenths(&mut st, 3);
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::CutTails).unwrap();
    tenths(&mut st, 1);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    tenths(&mut st, 3)
}

#[test]
fn a_tail_goes_on_when_the_playhead_is_moved_and_ends_at_another_stop_or_song() {
    let (mut st, tx) = tone_through(PLATE);
    tenths(&mut st, 3);
    tx.send(Cmd::Stop).unwrap();
    tx.send(Cmd::Locate(0)).unwrap();
    assert!(tenths(&mut st, 1)[0] > 0.01);
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 0);
    tx.send(Cmd::Locate(96_000)).unwrap();
    assert!(tenths(&mut st, 1)[0] > 0.01);
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 96_000);
    tx.send(Cmd::Stop).unwrap();
    assert_eq!(tenths(&mut st, 2), [0.0, 0.0]);

    // Also when both come before anything of the tail was rendered.
    for second in [Cmd::Stop, Cmd::CutTails] {
        let (mut st, tx) = tone_through(PLATE);
        tenths(&mut st, 3);
        tx.send(Cmd::Stop).unwrap();
        tx.send(second).unwrap();
        assert_eq!(tenths(&mut st, 2), [0.0, 0.0]);
    }
}

/// The app sees that playback ended by itself, and sends its Stop, some time after.
#[test]
fn a_tail_goes_on_past_the_end_of_playback_and_the_stop_that_follows() {
    let (mut st, tx) = tone_through(PLATE);
    tx.send(Cmd::Play { id: 0, from: 0, end: Some(14_400), looped: None }).unwrap();
    // Playback ends inside a callback, which goes on with the tail.
    let mut out = vec![0.0f32; 2 * 16_000];
    st.fill(&mut out, 2);
    let quietest = out[2 * 14_400..].chunks(400).map(|c| c.iter().fold(0.0f32, |m, x| m.max(x.abs()))).fold(1.0f32, f32::min);
    assert!(quietest > 0.01, "{quietest}");
    let before = tenths(&mut st, 1)[0];
    assert!(before > 0.01);
    assert!(!st.shared.playing.load(Ordering::Relaxed));
    assert_eq!(st.shared.position.load(Ordering::Relaxed), 14_400);
    tx.send(Cmd::Stop).unwrap();
    assert!(tenths(&mut st, 1)[0] > 0.2 * before);
    tx.send(Cmd::Stop).unwrap();
    assert_eq!(tenths(&mut st, 1), [0.0]);
}

#[test]
fn a_slow_delay_repeats_after_a_stop_until_it_is_not_heard() {
    let (mut st, tx) = tone_through(&[("mod_delay", &[("mix", 100.0), ("time", 2000.0), ("feedback", 30.0), ("depth", 0.0)])]);
    tenths(&mut st, 3);
    tx.send(Cmd::Stop).unwrap();
    let tail = tenths(&mut st, 60);
    let loudest = |from: usize| tail[from..from + 4].iter().fold(0.0f32, |m, x| m.max(*x));
    assert!(tail[..15].iter().all(|x| *x < 1e-3), "silent before the first repeat: {tail:?}");
    assert!(loudest(17) > 0.1, "{tail:?}");
    assert!(loudest(37) > 0.02, "{tail:?}");
}

/// Neither ever gets quieter by itself.
#[test]
fn a_generator_stops_at_once_and_an_endless_sound_fades_out() {
    let (mut st, tx) = tone_through(&[("signal_generator", &[])]);
    assert!(tenths(&mut st, 2)[1] > 0.0);
    tx.send(Cmd::Stop).unwrap();
    assert_eq!(tenths(&mut st, 60), [0.0; 60]);

    let mut ring = crate::ring_out::RingOut::new(0, false);
    let mut gains = Vec::new();
    while !ring.over {
        gains.extend(ring.rendered(0.5, 480, 48_000.0, false));
        assert!(gains.len() <= 50);
    }
    assert_eq!((gains.first().unwrap().0, gains.last().unwrap().1), (1.0, 0.0));
    assert!(gains.windows(2).all(|w| w[0].1 == w[1].0), "in one line: {gains:?}");
}

#[test]
fn a_note_that_sounds_at_the_stop_is_let_go_and_rings_out() {
    use soundcraft_midi::{Note, Sequence};
    let (mut st, tx, _feed, mut s, t) = keyboard_session();
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 3_840 });
    let id = s.new_clip_id();
    let track = s.track_mut(t).unwrap();
    track.mixer.record_arm = false;
    track.instrument.as_mut().unwrap().params.insert("amp_release".into(), 800.0);
    track.playlist_mut().unwrap().clips.push(soundcraft_model::Clip::midi(id, "held", 0, 96_000, seq));
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let playing = tenths(&mut st, 5)[4];
    tx.send(Cmd::Stop).unwrap();
    let tail = tenths(&mut st, 100);
    assert!(tail[0] > 0.3 * playing, "{playing} then {tail:?}");
    assert!(tail[95..].iter().all(|x| *x == 0.0), "{tail:?}");
}

#[test]
fn a_generator_on_the_master_stops_at_once() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let (mut st, tx) = audio_output_state_with(ChannelFormat::Stereo, vec![vec![0.0; 48_000]; 2], |s| {
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::new("signal_generator"));
    });
    assert!(tenths(&mut st, 2)[1] > 0.0);
    tx.send(Cmd::Stop).unwrap();
    assert_eq!(tenths(&mut st, 10), [0.0; 10]);
}

/// The note the editor auditions is let go when the playhead moves; the clip's note goes on dying away as it would
/// without it.
#[test]
fn an_audition_that_ends_leaves_the_tail_of_the_same_instrument() {
    use soundcraft_midi::{Note, Sequence};
    use soundcraft_mix::{Audition, AuditionEvent};
    let (mut st, tx, feed, mut s, t) = keyboard_session();
    feed.set_connected(0);
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 48, velocity: 127, release_velocity: 64, channel: 0, start: 0, length: 3_840 });
    let id = s.new_clip_id();
    let track = s.track_mut(t).unwrap();
    track.mixer.record_arm = false;
    track.instrument.as_mut().unwrap().params.insert("amp_release".into(), 5_000.0);
    track.playlist_mut().unwrap().clips.push(soundcraft_model::Clip::midi(id, "held", 0, 96_000, seq));
    tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    tenths(&mut st, 5);
    tx.send(Cmd::Stop).unwrap();
    let before = tenths(&mut st, 2)[1];
    assert!(st.shared.audition.push(Audition { track: t, event: AuditionEvent::On { note: 72, velocity: 1 } }));
    tenths(&mut st, 1);
    tx.send(Cmd::CutAuditions(st.shared.audition.cut())).unwrap();
    tx.send(Cmd::Locate(0)).unwrap();
    let after = tenths(&mut st, 2)[1];
    assert!(before > 0.01 && after > 0.3 * before, "{before} then {after}");
    assert!(!st.mix.auditioning());
}

/// A track that repeats almost without end rings out while another one hears its input, which goes by the automation
/// where the playhead is moved to and is still heard when the longest tail is over.
#[test]
fn a_monitored_input_is_heard_past_the_end_of_a_tail() {
    use soundcraft_model::{AutoParam, AutomationLane, ChannelFormat, Insert, Route, TrackKind};
    let tone: Vec<f32> = (0..24_000).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin()).collect();
    let (mut st, tx) = audio_output_state_with(ChannelFormat::Stereo, vec![tone.clone(), tone], |s| {
        let mut delay = Insert::new("mod_delay");
        for (name, value) in [("mix", 100.0), ("time", 200.0), ("feedback", 99.0), ("depth", 0.0)] {
            delay.params.insert(name.into(), value);
        }
        s.tracks[0].mixer.inserts[0] = Some(delay);
        // Its input isn't heard for that.
        s.tracks[0].mixer.record_arm = true;
        let input = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let track = s.track_mut(input).unwrap();
        track.mixer.input = Route::Hardware("In 1".into());
        track.mixer.input_monitor = true;
        let mut mute = AutomationLane::new(AutoParam::Mute);
        mute.set_point(0, 0.0);
        mute.set_point(96_000, 1.0);
        mute.set_point(192_000, 0.0);
        track.automation.push(mute);
    });
    let ring = record::InputRing::new(1, 48_000);
    tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
    let play = |st: &mut AudioState, input: f32, count: usize| -> f32 {
        let mut last = 0.0;
        for _ in 0..count {
            let mut out = vec![0.0f32; 960];
            ring.push(&[input; 480]);
            st.fill(&mut out, 2);
            last = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        }
        last
    };
    play(&mut st, 0.0, 40);
    tx.send(Cmd::Stop).unwrap();
    assert!(play(&mut st, 0.0, 100) > 0.05, "the delay repeats");
    assert!(st.shared.ringing.load(Ordering::Relaxed));
    // Past the longest tail (30 s): only the input is heard.
    play(&mut st, 0.0, 3_000);
    assert!(!st.shared.ringing.load(Ordering::Relaxed));
    assert_eq!(play(&mut st, 0.0, 30), 0.0, "nothing of the tail is left");
    assert!(play(&mut st, 0.25, 30) > 0.1, "the input is heard");

    // Nor in a track that is made inactive while it rings, and active again later.
    let set = |st: &AudioState, inactive: bool| {
        let mut s = Session::clone(&st.session);
        s.tracks[0].inactive = inactive;
        s.tracks[0].mixer.input_monitor = inactive;
        tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    };
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    play(&mut st, 0.0, 40);
    tx.send(Cmd::Stop).unwrap();
    assert!(play(&mut st, 0.0, 100) > 0.05, "the delay repeats");
    set(&st, true);
    play(&mut st, 0.0, 3_000);
    assert!(!st.shared.ringing.load(Ordering::Relaxed));
    set(&st, false);
    assert_eq!((0..30).map(|_| play(&mut st, 0.0, 1)).fold(0.0, f32::max), 0.0, "nothing of the tail is left");

    // A new pass, stopped where the input is heard, and the playhead moved to where it is muted.
    tx.send(Cmd::Play { id: 0, from: 48_000, end: None, looped: None }).unwrap();
    play(&mut st, 0.25, 10);
    tx.send(Cmd::Stop).unwrap();
    assert!(play(&mut st, 0.25, 10) > 0.1);
    tx.send(Cmd::Locate(120_000)).unwrap();
    assert_eq!(play(&mut st, 0.25, 30), 0.0, "muted here");
}

/// What is left of a tail on the Master fader when an input kept it from being cut isn't heard when an input is
/// monitored again later.
#[test]
fn a_tail_left_on_the_master_is_gone_when_monitoring_starts_again() {
    use soundcraft_model::{ChannelFormat, Insert, Route, TrackKind};
    let tone: Vec<f32> = (0..24_000).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin()).collect();
    let (mut st, tx) = audio_output_state_with(ChannelFormat::Stereo, vec![tone.clone(), tone], |s| {
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let mut delay = Insert::new("mod_delay");
        for (name, value) in [("mix", 100.0), ("time", 200.0), ("feedback", 99.0), ("depth", 0.0)] {
            delay.params.insert(name.into(), value);
        }
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(delay);
        let input = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let track = s.track_mut(input).unwrap();
        track.mixer.input = Route::Hardware("In 1".into());
        track.mixer.input_monitor = true;
    });
    let ring = record::InputRing::new(1, 48_000);
    tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
    let silent_input = |st: &mut AudioState, count: usize| -> f32 {
        let mut loudest = 0.0f32;
        for _ in 0..count {
            let mut out = vec![0.0f32; 960];
            ring.push(&[0.0; 480]);
            st.fill(&mut out, 2);
            loudest = out.iter().fold(loudest, |m, x| m.max(x.abs()));
        }
        loudest
    };
    silent_input(&mut st, 40);
    tx.send(Cmd::Stop).unwrap();
    silent_input(&mut st, 3_100);
    assert!(!st.shared.ringing.load(Ordering::Relaxed));
    assert!(silent_input(&mut st, 100) > 0.01, "the live sound may run through the master, so the tail is left there");
    let monitor = |st: &AudioState, on: bool| {
        let mut s = Session::clone(&st.session);
        s.tracks.iter_mut().filter(|t| t.mixer.input == Route::Hardware("In 1".into())).for_each(|t| t.mixer.input_monitor = on);
        tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
    };
    monitor(&st, false);
    silent_input(&mut st, 10);
    monitor(&st, true);
    assert_eq!(silent_input(&mut st, 100), 0.0);

    // Cut by hand while the input is still monitored.
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    silent_input(&mut st, 40);
    tx.send(Cmd::Stop).unwrap();
    silent_input(&mut st, 3_100);
    assert!(silent_input(&mut st, 100) > 0.01);
    tx.send(Cmd::CutTails).unwrap();
    assert_eq!(silent_input(&mut st, 100), 0.0);
}

/// On a device at another rate than the session, the tail goes on from the sound without a jump, both at a Stop and
/// where playback ends by itself.
#[test]
fn a_tail_starts_without_a_jump_on_a_device_at_another_rate() {
    use soundcraft_model::Insert;
    for (session_rate, device_rate) in [(48_000, 44_100), (48_000, 96_000), (44_100, 48_000)] {
        let seconds = |s: f64, rate: u32| (s * f64::from(rate)) as usize;
        for ends_by_itself in [false, true] {
            // Nothing but repeats 200 ms late: the tone goes on that long after playback.
            let (mut st, tx) = clip_on_a_device(session_rate, device_rate, tone(220.0, session_rate));
            st.fill(&mut [0.0], 1);
            let mut s = Session::clone(&st.session);
            for t in &mut s.tracks {
                t.mixer.input_monitor = false;
                if !t.clips().is_empty() {
                    let mut delay = Insert::new("mod_delay");
                    for (name, value) in [("mix", 100.0), ("time", 200.0), ("feedback", 0.0), ("depth", 0.0)] {
                        delay.params.insert(name.into(), value);
                    }
                    t.mixer.inserts[0] = Some(delay);
                }
            }
            tx.send(Cmd::Session(Arc::new(s), Vec::new(), None)).unwrap();
            let end = seconds(0.4, session_rate) as i64;
            tx.send(Cmd::Play { id: 0, from: 0, end: ends_by_itself.then_some(end), looped: None }).unwrap();
            let mut out = vec![0.0f32; seconds(0.55, device_rate)];
            let stop = seconds(0.4, device_rate);
            let mut told = false;
            for (i, callback) in out.chunks_mut(256).enumerate() {
                if !ends_by_itself && !told && i * 256 >= stop {
                    tx.send(Cmd::Stop).unwrap();
                    told = true;
                }
                st.fill(callback, 1);
            }
            assert!(!st.shared.playing.load(Ordering::Relaxed));
            if ends_by_itself {
                assert_eq!(st.shared.position.load(Ordering::Relaxed), end);
            }
            let step = |part: &[f32]| part.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
            let (before, after) = (step(&out[seconds(0.25, device_rate)..seconds(0.38, device_rate)]), step(&out[seconds(0.38, device_rate)..]));
            assert!(before > 0.005, "the tone is heard: {before}");
            assert!(after < 1.05 * before, "{session_rate} to {device_rate} Hz, by itself: {ends_by_itself}: {after} after {before}");
        }
    }
}

fn pdc_session(right: Vec<f32>) -> (Session, TrackId, TrackId, soundcraft_model::BusId) {
    use craft_audio::AudioBuffer;
    use soundcraft_model::{ChannelFormat, Clip, Insert, Route, SourceAudio, SourceId, TrackKind};
    let mut session = Session::default();
    let vox = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Synthetic left"));
    let reference = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Synthetic right"));
    let frames = right.len();
    session.pool.insert(SourceId(801), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames], right] })));
    let clip = session.new_clip_id();
    session.track_mut(reference).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(
        clip,
        "Synthetic right",
        SourceId(801),
        0,
        0,
        frames as i64,
    ));
    let b0 = session.add_bus("First", ChannelFormat::Stereo);
    let b1 = session.add_bus("Second", ChannelFormat::Stereo);
    session.track_mut(vox).unwrap().mixer.output = Route::Bus(b0);
    let first = session.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("First"));
    let first = &mut session.track_mut(first).unwrap().mixer;
    first.input = Route::Bus(b0);
    first.output = Route::Bus(b1);
    let second = session.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Second"));
    let second = &mut session.track_mut(second).unwrap().mixer;
    second.input = Route::Bus(b1);
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    comp.params.insert("ratio".into(), 1.0);
    second.inserts[0] = Some(comp.clone());
    let effects = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    session.track_mut(effects).unwrap().mixer.inserts[0] = Some(comp);

    (session, vox, reference, b0)
}

#[test]
fn prepared_path_pdc_retains_the_playing_reference_and_returns_old_storage() {
    use soundcraft_model::{ChannelFormat, Route, SendSlot};
    let (mut session, vox, reference, b0) = pdc_session(vec![0.125; 8192]);
    let shared = test_shared();
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let start = Arc::new(session.clone());
    let mut state = AudioState::new(rx, Arc::clone(&shared), Arc::clone(&start), 48_000.0, gtx);
    let mut side = Side::new(48_000.0, grx);
    assert!(side.publish_session(&tx, start, &StateGenerations::new(), None, &mut |_, read| read()));
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2 * BLOCK];
    for _ in 0..3 {
        state.fill(&mut out, 2);
    }
    assert!(state.mix.latency > 0, "the sustained observation is really delayed");
    assert!(out.iter().skip(1).step_by(2).all(|s| (*s - 0.125).abs() < 1e-4));

    let unused = session.add_bus("Unused", ChannelFormat::Stereo);
    let mut muted = SendSlot::new(Route::Bus(unused));
    muted.mute = true;
    session.track_mut(reference).unwrap().mixer.sends[0] = Some(muted);
    assert!(side.publish_session(&tx, Arc::new(session.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    state.fill(&mut out, 2);
    assert!(out.iter().skip(1).step_by(2).all(|s| (*s - 0.125).abs() < 1e-4), "the callback did not erase delayed audio");
    assert!(side.last_publication().unwrap().lock().unwrap().retains_path());

    for output in [Route::Main, Route::Bus(b0)] {
        session.track_mut(vox).unwrap().mixer.output = output;
        assert!(side.publish_session(&tx, Arc::new(session.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        state.fill(&mut out, 2);
        assert_eq!(state.mix.latency, 240);
        assert!(out.iter().skip(1).step_by(2).all(|s| (*s - 0.125).abs() < 1e-4));
        assert!(side.last_publication().unwrap().lock().unwrap().retains_path());
        side.collect_garbage();
    }
}

/// What delay compensation still holds at the Stop is the start of the tail.
#[test]
fn a_tail_starts_with_what_the_path_delays_hold() {
    let (session, ..) = pdc_session(vec![0.125; 8192]);
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let session = Arc::new(session);
    let mut state = AudioState::new(rx, test_shared(), Arc::clone(&session), 48_000.0, gtx);
    let mut side = Side::new(48_000.0, grx);
    assert!(side.publish_session(&tx, session, &StateGenerations::new(), None));
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2 * BLOCK];
    for _ in 0..3 {
        state.fill(&mut out, 2);
    }
    let held = state.mix.latency;
    assert!(held > 0 && held < BLOCK);
    tx.send(Cmd::Stop).unwrap();
    state.fill(&mut out, 2);
    let (tail, rest) = out.as_chunks::<2>().0.split_at(held);
    assert!(tail.iter().all(|x| (x[1] - 0.125).abs() < 1e-4), "{:?}", tail.iter().position(|x| (x[1] - 0.125).abs() >= 1e-4));
    assert!(rest.iter().all(|x| x[1].abs() < 1e-4));
}

#[test]
fn path_pdc_transport_reset_requires_real_preroll() {
    for order in ["before play", "after play", "before locate", "after locate"] {
        let mut right = vec![0.0; 8192];
        right[0] = 0.125;
        let (mut s, _, _, _) = pdc_session(right);
        let shared = test_shared();
        let (tx, rx) = channel();
        let (gtx, grx) = channel();
        let mut side = Side::new(48_000.0, grx);
        let mut state = AudioState::new(rx, shared, Arc::new(Session::default()), 48_000.0, gtx);
        let mut out = vec![0.0f32; 2 * BLOCK];
        let mut publish = |s: &Session| {
            assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        };
        if order.contains("locate") {
            publish(&s);
            tx.send(Cmd::Play { id: 0, from: 1024, end: None, looped: None }).unwrap();
            state.fill(&mut out, 2);
            s.add_bus("Edit", soundcraft_model::ChannelFormat::Stereo);
        }
        if order.starts_with("before") {
            publish(&s);
        }
        let command = if order.contains("locate") { Cmd::Locate(0) } else { Cmd::Play { id: 0, from: 0, end: None, looped: None } };
        tx.send(command).unwrap();
        if order.starts_with("after") {
            publish(&s);
        }
        state.fill(&mut out, 2);
        let peaks: Vec<_> = out.as_chunks::<2>().0.iter().enumerate().filter_map(|(i, x)| (x[1].abs() > 0.01).then_some(i)).collect();
        assert_eq!(peaks, [240], "{order}");
    }
}

#[test]
fn path_pdc_replacements_do_not_wait_for_previous_retirement() {
    let (mut s, _, _, _) = pdc_session(vec![0.125; 8192]);
    let shared = test_shared();
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut state = AudioState::new(rx, shared, Arc::new(Session::default()), 48_000.0, gtx);
    let mut out = vec![0.0f32; 2 * BLOCK];
    let mut slots = Vec::new();
    for n in 0..3 {
        s.add_bus(&format!("Edit {n}"), soundcraft_model::ChannelFormat::Stereo);
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        slots.push(side.last_publication().unwrap());
        if n == 1 {
            // Coalesce both a new graph and a same-shape edit into the pending
            // publication. The latter must preserve the replacement graph.
            s.add_bus("Coalesced", soundcraft_model::ChannelFormat::Stereo);
            for _ in 0..2 {
                assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
                assert!(Arc::ptr_eq(&slots[n], &side.last_publication().unwrap()));
            }
        }
        if n == 0 {
            tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        }
        state.fill(&mut out, 2);
        assert_eq!(state.mix.latency, 240, "edit {n}");
        if n != 0 {
            assert!(out.as_chunks::<2>().0.iter().all(|x| (x[1] - 0.125).abs() < 1e-4));
        }
    }
    assert!(slots[1..].iter().all(|slot| slot.lock().unwrap().retains_path()));
    let previous = Arc::downgrade(&slots[1]);
    drop(slots);
    side.collect_garbage();
    assert!(previous.upgrade().is_none());
}

#[test]
fn a_lagging_callback_leaves_one_waiting_plan_not_one_per_publication() {
    let (mut s, _, _, _) = pdc_session(vec![0.125; 8192]);
    let shared = test_shared();
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut state = AudioState::new(rx, shared, Arc::new(Session::default()), 48_000.0, gtx);
    let mut slots = Vec::new();
    for n in 0..4 {
        s.add_bus(&format!("Edit {n}"), soundcraft_model::ChannelFormat::Stereo);
        assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        // A command between two edits keeps the second from coalescing into the first.
        side.seal_publication();
        slots.push(side.last_publication().unwrap());
    }
    let waiting = |slots: &[Arc<PublicationSlot>]| slots.iter().filter(|slot| slot.lock().unwrap().waits_with_path()).count();
    assert_eq!(waiting(&slots), 1, "only the newest plan waits while the callback lags");
    assert!(slots[3].lock().unwrap().waits_with_path());

    // Once the callback catches up it plays the newest plan, and the control side takes the storage back.
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2 * BLOCK];
    state.fill(&mut out, 2);
    assert_eq!(state.mix.latency, 240);
    assert_eq!(waiting(&slots), 0);
}

#[test]
fn a_callback_that_runs_while_the_next_plan_is_made_keeps_the_reference() {
    // A changing signal shows any move in time.
    let signal: Vec<f32> = (0..8192).map(|i| 0.1 + (i % 997) as f32 / 4000.0).collect();
    let (mut s, _, _, _) = pdc_session(signal.clone());
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let start = Arc::new(s.clone());
    let state = Arc::new(Mutex::new(AudioState::new(rx, test_shared(), Arc::clone(&start), 48_000.0, gtx)));
    assert!(side.publish_session(&tx, start, &StateGenerations::new(), None, &mut |_, read| read()));
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let fill = {
        let state = Arc::clone(&state);
        move || {
            let mut out = vec![0.0f32; 2 * BLOCK];
            state.lock().unwrap().fill(&mut out, 2);
            out
        }
    };
    fill();
    fill();
    // The reference reaches the output 240 frames late, in every block.
    let on_time =
        |out: &[f32], block: usize| out.as_chunks::<2>().0.iter().enumerate().all(|(i, x)| (x[1] - signal[block * BLOCK + i - 240]).abs() < 1e-4);

    s.add_bus("Queued", soundcraft_model::ChannelFormat::Stereo);
    assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
    let between = Arc::new(Mutex::new(Vec::new()));
    side.before_queue = Some(Box::new({
        let (between, fill) = (Arc::clone(&between), fill.clone());
        move || between.lock().unwrap().extend(fill())
    }));
    s.add_bus("Next", soundcraft_model::ChannelFormat::Stereo);
    assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));

    let between = between.lock().unwrap();
    assert_eq!(between.len(), 2 * BLOCK, "the callback ran once");
    assert!(on_time(&between, 2), "the queued edit played with its own plan");
    assert!(on_time(&fill(), 3), "and the next edit with its own");
}

/// The next plan can also go into the publication that waits, whole or with new parts.
#[test]
fn a_plan_that_joins_the_waiting_publication_takes_the_earlier_one() {
    for adds_bus in [false, true] {
        let (mut s, vox, _, _) = pdc_session(vec![0.125; 8192]);
        let (tx, _rx) = channel();
        let (_gtx, grx) = channel();
        let mut side = Side::new(48_000.0, grx);
        let mut publish = |s: &Session, seal: bool| {
            assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
            let slot = side.last_publication().unwrap();
            if seal {
                side.seal_publication();
            }
            slot
        };
        let earlier = publish(&s, true);
        // The same routing: it brings no plan.
        s.track_mut(vox).unwrap().mixer.volume_db = -6.0;
        let waiting = publish(&s, false);
        assert!(earlier.lock().unwrap().waits_with_path());
        assert!(!waiting.lock().unwrap().waits_with_path());

        if adds_bus {
            s.add_bus("Next", soundcraft_model::ChannelFormat::Stereo);
        } else {
            s.track_mut(vox).unwrap().mixer.output = soundcraft_model::Route::Main;
        }
        assert!(Arc::ptr_eq(&waiting, &publish(&s, false)), "adds_bus={adds_bus}");
        assert!(waiting.lock().unwrap().waits_with_path(), "adds_bus={adds_bus}");
        assert!(!earlier.lock().unwrap().waits_with_path(), "adds_bus={adds_bus}");
    }
}

#[test]
fn live_path_edits_preserve_pending_and_incoming_transients() {
    use soundcraft_model::{Route, SendSlot, TrackKind};
    for moving in [false, true] {
        let mut right = vec![0.; 8192];
        right[2 * BLOCK - 32] = 0.125;
        right[2 * BLOCK + 16] = 0.25;
        let (mut s, _, reference, _) = pdc_session(right);
        if moving {
            s.tracks[2].mixer.inserts[0] = s.tracks[3].mixer.inserts[0].take();
            let mut send = SendSlot::new(Route::Bus(s.busses[1].id));
            send.level_db = -6.0;
            s.track_mut(reference).unwrap().mixer.sends[0] = Some(send);
        }
        let run = |edit, contend, copy| {
            let (tx, rx) = channel();
            let (gtx, grx) = channel();
            let mut side = Side::new(48_000.0, grx);
            let start = Arc::new(s.clone());
            let mut state = AudioState::new(rx, test_shared(), Arc::clone(&start), 48_000.0, gtx);
            assert!(side.publish_session(&tx, Arc::clone(&start), &StateGenerations::new(), None, &mut |_, read| read()));
            tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
            let mut out = vec![0.0f32; 2 * BLOCK];
            state.fill(&mut out, 2);
            state.fill(&mut out, 2);
            if edit {
                let mut changed = s.clone();
                if moving {
                    let sends = &mut changed.track_mut(reference).unwrap().mixer.sends;
                    if copy {
                        sends[1] = sends[0].clone();
                    } else {
                        sends.swap(0, 1);
                    }
                } else {
                    changed.tracks.retain(|t| t.kind != TrackKind::Aux);
                }
                assert!(side.publish_session(&tx, Arc::new(changed), &StateGenerations::new(), None, &mut |_, read| read()));
            }
            side.seal_publication();
            tx.send(Cmd::Recording(false, 0)).unwrap();
            if edit && !moving {
                assert!(side.publish_session(&tx, start, &StateGenerations::new(), None, &mut |_, read| read()));
            }
            let slot = side.last_publication().unwrap();
            if contend {
                // Drain commands without requesting a render. The UI then
                // briefly holds the consumed slot while the callback plays.
                state.fill(&mut [], 2);
                let guard = slot.lock().unwrap();
                state.fill(&mut out, 2);
                assert!(!guard.retains_path());
            } else {
                state.fill(&mut out, 2);
            }
            let mut samples = out.clone();
            state.fill(&mut out, 2);
            samples.extend(out);
            if edit {
                assert!(slot.lock().unwrap().retains_path());
            }
            samples.as_chunks::<2>().0.iter().enumerate().filter_map(|(i, x)| (x[1].abs() > 1e-4).then_some((i, x[1]))).collect::<Vec<_>>()
        };
        let control = run(false, false, false);
        assert_eq!(control.iter().map(|p| p.0).collect::<Vec<_>>(), [208, 256]);
        for contend in [false, true] {
            assert_eq!(run(true, contend, false), control, "moving={moving}, contend={contend}");
        }
        if moving {
            let copied = run(true, false, true);
            assert_eq!(copied.len(), 2);
            assert_eq!(copied[0], control[0], "a copy cannot take the original's pending pulse");
            assert_eq!(copied[1].0, control[1].0);
            assert!(copied[1].1 > control[1].1, "the new send contributes exactly on time");
        }
    }
}

#[test]
fn a_muted_send_resizing_path_history_keeps_both_pending_pulses() {
    use soundcraft_model::{ChannelFormat, Route, SendSlot, TrackKind};
    let mut signal = vec![0.; 6 * BLOCK];
    for n in [2, 4] {
        signal[n * BLOCK - 32] = 0.125;
        signal[n * BLOCK + 16] = 0.25;
    }
    let (mut s, _, reference, _) = pdc_session(signal);
    s.tracks[2].mixer.inserts[0] = s.tracks[3].mixer.inserts[0].take();
    let mut send = SendSlot::new(Route::Bus(s.busses[1].id));
    send.level_db = -6.;
    s.track_mut(reference).unwrap().mixer.sends[0] = Some(send);
    // Five stereo outputs, one stereo send and 249 more stereo outputs.
    // With scratch reserved, 510 channels fit 16,384 frames, 512 fit 8,192.
    for _ in 0..249 {
        s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    }
    let unused = s.add_bus("Unused", ChannelFormat::Stereo);
    let run = |edit| {
        let (tx, rx) = channel();
        let (gtx, grx) = channel();
        let mut side = Side::new(48_000., grx);
        let mut state = AudioState::new(rx, test_shared(), Arc::new(s.clone()), 48_000., gtx);
        let mut session = s.clone();
        let mut out = vec![0.0f32; 2 * BLOCK];
        let mut peaks = Vec::new();
        for n in 0..6 {
            if n == 0 || (edit && matches!(n, 2 | 4)) {
                let mut muted = SendSlot::new(Route::Bus(unused));
                muted.mute = true;
                session.tracks[5].mixer.sends[0] = (n == 2).then_some(muted);
                assert!(side.publish_session(&tx, Arc::new(session.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
            }
            if n == 0 {
                tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
            }
            state.fill(&mut out, 2);
            side.collect_garbage();
            peaks.extend(out.as_chunks::<2>().0.iter().enumerate().filter_map(|(i, x)| (x[1].abs() > 1e-4).then_some((n * BLOCK + i, x[1]))));
        }
        peaks
    };
    let control = run(false);
    let edited = run(true);
    assert_eq!(control.len(), 4);
    assert_eq!(edited, control);
}

#[test]
fn first_folder_and_undo_keep_the_playing_reference_continuous() {
    use soundcraft_model::{Route, TrackKind};
    let signal: Vec<_> = (0..10 * BLOCK).map(|i| 0.125 + (i % 251) as f32 / 4096.).collect();
    let (mut folder, vox, _, _) = pdc_session(signal.clone());
    folder.tracks[0].mixer.inserts[0] = folder.tracks[3].mixer.inserts[0].take();
    folder.tracks.truncate(3);
    folder.tracks[2].kind = TrackKind::Folder;
    folder.tracks[2].mixer.output = Route::Main;
    let mut plain = folder.clone();
    plain.tracks.pop();
    plain.track_mut(vox).unwrap().mixer.output = Route::Main;
    let mut inactive = folder.clone();
    inactive.tracks[2].inactive = true;
    inactive.track_mut(vox).unwrap().mixer.output = Route::Main;
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000., grx);
    let mut state = AudioState::new(rx, test_shared(), Arc::new(plain.clone()), 48_000., gtx);
    let mut wrong = Vec::new();
    for (n, session) in [&plain, &folder, &plain, &folder, &inactive, &folder, &plain].into_iter().enumerate() {
        assert!(side.publish_session(&tx, Arc::new(session.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        if n == 0 {
            tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        }
        let mut out = vec![0.; 2 * BLOCK];
        state.fill(&mut out, 2);
        side.collect_garbage();
        let misses = out
            .as_chunks::<2>()
            .0
            .iter()
            .enumerate()
            .filter(|(i, x)| {
                let expected = (n * BLOCK + i).checked_sub(240).map_or(0., |at| signal[at]);
                (x[1] - expected).abs() > 1e-5
            })
            .count();
        if misses != 0 {
            wrong.push((n, misses));
        }
    }
    assert!(wrong.is_empty(), "wrong reference samples by block {wrong:?}");
}

#[test]
fn changing_the_send_tap_preserves_audio_already_in_flight() {
    use soundcraft_model::{Route, SendSlot};
    let (mut session, _, reference, bus) = pdc_session(vec![0.25; 8 * BLOCK]);
    session.tracks[0].mixer.inserts[0] = session.tracks[3].mixer.inserts[0].take();
    session.tracks.truncate(4);
    let source = &mut session.track_mut(reference).unwrap().mixer;
    source.output = Route::None;
    source.volume_db = -6.;
    let mut send = SendSlot::new(Route::Bus(bus));
    send.level_db = 0.;
    source.sends[0] = Some(send);
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000., grx);
    let mut state = AudioState::new(rx, test_shared(), Arc::new(session.clone()), 48_000., gtx);
    let mut wrong = Vec::new();
    for n in 0..6 {
        if n % 2 == 0 {
            session.track_mut(reference).unwrap().mixer.sends[0].as_mut().unwrap().pre_fader = n == 2;
            assert!(side.publish_session(&tx, Arc::new(session.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        }
        if n == 0 {
            tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        }
        let mut out = vec![0.; 2 * BLOCK];
        state.fill(&mut out, 2);
        side.collect_garbage();
        let misses = out
            .as_chunks::<2>()
            .0
            .iter()
            .enumerate()
            .filter(|(i, x)| {
                let at = n * BLOCK + i;
                let expected = if at < 240 {
                    0.
                } else if (2 * BLOCK..4 * BLOCK).contains(&(at - 240)) {
                    0.25
                } else {
                    0.25 * 10f32.powf(-6. / 20.)
                };
                (x[1] - expected).abs() > 1e-5
            })
            .count();
        if misses != 0 {
            wrong.push((n, misses));
        }
    }
    assert!(wrong.is_empty(), "wrong send samples by block {wrong:?}");
}

#[test]
fn a_main_send_and_a_named_send_keep_their_samples_across_live_edits() {
    use soundcraft_model::{ChannelFormat, OutputPath, Route, SendSlot};
    let signal: Vec<_> = (0..8 * BLOCK).map(|i| 0.125 + (i % 251) as f32 / 4096.).collect();
    let (mut s, _, reference, _) = pdc_session(signal.clone());
    s.tracks.truncate(4);
    s.outputs.push(OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
    let phones = Route::Hardware("phones".into());
    // The second return adds 240 samples to both destinations. The reference
    // reaches each by send only, so a missing edge or a second delay is audible.
    s.tracks[3].mixer.sends[0] = Some(SendSlot::new(phones.clone()));
    let source = &mut s.track_mut(reference).unwrap().mixer;
    source.output = Route::None;
    source.volume_db = -6.;
    for (i, target) in [Route::Main, phones].into_iter().enumerate() {
        source.sends[i] = Some(SendSlot { level_db: 0., ..SendSlot::new(target) });
    }
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000., grx);
    let mut state = AudioState::new(rx, test_shared(), Arc::new(s.clone()), 48_000., gtx);
    state.set_hardware_channels(4);
    let mut out = vec![0.; 4 * BLOCK];
    for n in 0..6 {
        if n % 2 == 0 {
            let alias = s.outputs[0].name.clone();
            let sends = &mut s.track_mut(reference).unwrap().mixer.sends;
            sends[0].as_mut().unwrap().target = if n == 2 { Route::Hardware(alias) } else { Route::Main };
            for send in sends.iter_mut().flatten() {
                send.pre_fader = n == 2;
            }
            assert!(side.publish_session(&tx, Arc::new(s.clone()), &StateGenerations::new(), None, &mut |_, read| read()));
        }
        if n == 0 {
            tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        }
        state.fill(&mut out, 4);
        side.collect_garbage();
        for (i, frame) in out.as_chunks::<4>().0.iter().enumerate() {
            let at = n * BLOCK + i;
            let expected = at.checked_sub(240).map_or(0., |j| {
                let gain = if (2 * BLOCK..4 * BLOCK).contains(&j) { 1. } else { 10f32.powf(-6. / 20.) };
                signal[j] * gain
            });
            assert!((frame[1] - expected).abs() < 1e-5 && (frame[3] - expected).abs() < 1e-5, "frame {at}: {frame:?} vs {expected}");
        }
    }
}

#[test]
fn named_outputs_report_take_latency_to_the_record_stamp() {
    use soundcraft_model::{ChannelFormat, OutputPath, Route};
    for (pdc, by_send) in [(false, false), (true, false), (true, true)] {
        let (mut st, tx) = audio_output_state_with(ChannelFormat::Stereo, vec![vec![0.125; 4800]; 2], |s| {
            s.edit.delay_compensation = pdc;
            s.outputs.push(OutputPath { name: "Music".into(), first_channel: 2, format: ChannelFormat::Stereo });
            let mixer = &mut s.tracks[0].mixer;
            let music = Route::Hardware("Music".into());
            if by_send {
                mixer.output = Route::None;
                let mut send = soundcraft_model::SendSlot::new(music);
                send.level_db = 0.;
                mixer.sends[0] = Some(send);
            } else {
                mixer.output = music;
            }
            let id = s.tracks[0].id;
            maximizers(s, id, 2);
        });
        st.set_hardware_channels(4);
        let mut side = Side::new(48_000., channel().1);
        assert!(side.publish_session(&tx, Arc::clone(&st.session), &StateGenerations::new(), None, &mut |_, read| read()));
        st.shared.heard.begin_record();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        st.callback_at = Some(std::time::Instant::now());
        let mut out = vec![0.; 4 * BLOCK];
        st.fill(&mut out, 4);
        assert!(out.as_chunks::<4>().0.iter().any(|frame| frame[2].abs() > 0.01));
        assert_eq!(st.shared.heard.take_start_compensation(0., 48_000.), if pdc { 2 * MAXIMIZER } else { 0 }, "pdc {pdc}, send {by_send}");
    }
}

/// An audio or MIDI input opened during playback brings its buffers along, and the ones it replaces are let go by the
/// control thread: the callback neither makes nor frees any.
#[test]
fn a_new_input_is_made_and_let_go_off_the_audio_thread() {
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    let t = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    assert!(side.publish_session(&tx, Arc::new(s), &StateGenerations::new(), None, &mut |_, read| read()));
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut before = None;
    for channels in [2, 8, 1, 1] {
        let (ring, feed) = (record::InputRing::new(channels, 48_000), Arc::new(midi::MidiFeed::default()));
        let made = ring.block.lock().unwrap()[0].as_ptr();
        let now = (Arc::downgrade(&ring), Arc::downgrade(&feed));
        side.send_input(&tx, ring, false);
        side.send_midi(&tx, feed);
        st.fill(&mut [0.0; 2048], 2);
        assert_eq!(st.mix.input.len(), channels);
        assert_eq!(st.mix.input[0].as_ptr(), made, "{channels} channels: plays through the buffers made with the input");
        if let Some((ring, feed)) = before.replace(now) {
            assert!(ring.strong_count() == 1 && feed.strong_count() == 1, "the callback was not the last to let them go");
            side.collect_garbage();
            assert!(ring.strong_count() == 0 && feed.strong_count() == 0, "and the control thread frees them");
        }
    }
    // An input that already gave its buffers to one callback has new ones for the next.
    let ring = side.inputs[0].clone();
    let (tx, rx) = channel();
    let (gtx, _grx) = channel();
    let mut next = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    side.send_input(&tx, Arc::clone(&ring), false);
    let made = ring.block.lock().unwrap()[0].as_ptr();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    next.fill(&mut [0.0; 2048], 2);
    assert_eq!(next.mix.input[0].as_ptr(), made);
}

/// `run` on a thread of its own that counts as the audio thread. It gets a function that fills one device block
/// and fails when the callback took memory from the system or gave it back.
fn on_the_audio_thread(run: impl FnOnce(&dyn Fn(&mut AudioState, &mut [f32], &str)) + Send) {
    std::thread::scope(|scope| {
        scope.spawn(|| {
            soundcraft_mix::mark_audio_thread();
            run(&|st, out, what| {
                let memory = allocation_counter::measure(|| st.fill(out, 2));
                assert_eq!((memory.count_total, memory.count_current), (0, 0), "{what}: (taken, taken less returned)");
            });
        });
    });
}

/// Real callbacks while a loop is recorded and the session changes: a fader, tracks, plugins, routes and delay
/// compensation. The first ones, right after the stream opened, may still take memory.
#[test]
fn the_callback_takes_no_memory_while_it_plays_records_and_is_edited() {
    use soundcraft_model::{ChannelFormat, Insert, Route, TrackKind};
    on_the_audio_thread(|fill| {
        let (mut st, tx, feed, mut s, keys) = keyboard_session();
        let mut side = Side::new(48_000.0, channel().1);
        // On solo, so the engine works out in every block which tracks it holds.
        let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        s.track_mut(folder).unwrap().mixer.solo = true;
        let voice = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(voice).unwrap().folder = Some(folder);
        let mixer = &mut s.track_mut(voice).unwrap().mixer;
        mixer.input = Route::Hardware("In 1".into());
        mixer.input_monitor = true;
        let ring = record::InputRing::new(1, 48_000);
        tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
        let shared = Arc::clone(&st.shared);
        let mut out = vec![0.0; 4096];
        publish(&mut side, &tx, s.clone());
        st.fill(&mut out, 2);
        let mut heard = false;
        // Past the number of tracks the engine first has room for.
        for n in 0..80 {
            tx.send(Cmd::Recording(true, 0)).unwrap();
            tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 3000)) }).unwrap();
            for len in [1024, 4096, 128, 666] {
                ring.push(&[0.5; 2048]);
                for key in 0..40 {
                    feed.receive(0, &[0x90, 40 + key, 100]);
                    feed.receive(0, &[0x80, 40 + key, 0]);
                }
                fill(&mut st, &mut out[..len], "playing");
                heard |= out[..len].iter().any(|x| *x != 0.0);
                let held = shared.meters.lock().unwrap();
                fill(&mut st, &mut out[..len], "the UI reads the meters");
                drop(held);
                shared.speed.store(500, Ordering::Relaxed);
                fill(&mut st, &mut out[..len], "half speed");
                shared.speed.store(1000, Ordering::Relaxed);
            }
            let mut edit = |s: &soundcraft_model::Session, what: &str| {
                publish(&mut side, &tx, s.clone());
                fill(&mut st, &mut out[..512], what);
                fill(&mut st, &mut out[..512], what);
            };
            s.track_mut(voice).unwrap().mixer.volume_db = -(n as f32);
            edit(&s, "a fader");
            let kind = if n % 2 == 0 { TrackKind::Audio } else { TrackKind::Aux };
            let new = s.add_track(kind, ChannelFormat::Stereo, None);
            s.track_mut(new).unwrap().folder = Some(folder);
            edit(&s, "a new track");
            s.track_mut(new).unwrap().mixer.inserts[0] = Some(Insert::new(["compressor", "maximizer", "plate_reverb"][n % 3]));
            edit(&s, "a new plugin");
            s.track_mut(new).unwrap().mixer.output = Route::None;
            edit(&s, "another route");
            s.edit.delay_compensation = n % 2 == 0;
            edit(&s, "delay compensation");
            s.track_mut(new).unwrap().mixer.inserts[0] = None;
            edit(&s, "a plugin removed");
            tx.send(Cmd::Locate(500)).unwrap();
            fill(&mut st, &mut out, "a jump");
            tx.send(Cmd::Stop).unwrap();
            tx.send(Cmd::Recording(false, 0)).unwrap();
            fill(&mut st, &mut out, "stopping");
        }
        s.tracks.retain(|t| t.id == keys);
        publish(&mut side, &tx, s);
        fill(&mut st, &mut out, "tracks removed");
        assert!(heard, "something played");
    });
}

/// Every built-in plugin, on a mono and on a stereo track: playing, looping, jumping and stopping.
#[test]
fn no_built_in_plugin_takes_memory_in_the_callback() {
    use soundcraft_dsp::Category;
    use soundcraft_model::{ChannelFormat, Clip, Insert, SourceAudio, SourceId, TrackKind};
    on_the_audio_thread(|fill| {
        for info in soundcraft_dsp::plugins() {
            for format in [ChannelFormat::Mono, ChannelFormat::Stereo] {
                let (mut st, tx, feed, mut s, keys) = keyboard_session();
                let mut side = Side::new(48_000.0, channel().1);
                let t = s.add_track(TrackKind::Audio, format, None);
                let tone: Vec<f32> = (0..24_000).map(|i| 0.5 * (0.06 * i as f32).sin()).collect();
                let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone; format.channels()] };
                s.pool.insert(SourceId(6), Arc::new(SourceAudio::new(audio)));
                let id = s.new_clip_id();
                let track = s.track_mut(t).unwrap();
                track.playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(6), 0, 0, 24_000));
                if info.category == Category::Instrument {
                    s.track_mut(keys).unwrap().instrument = Some(Insert::new(info.id));
                } else {
                    track.mixer.inserts[0] = Some(Insert::new(info.id));
                }
                publish(&mut side, &tx, s);
                let mut out = [0.0; 1024];
                st.fill(&mut out, 2);
                tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: Some(Range::new(0, 20_000)) }).unwrap();
                for block in 0..80 {
                    match block {
                        60 => tx.send(Cmd::Locate(5_000)).unwrap(),
                        70 => tx.send(Cmd::Stop).unwrap(),
                        _ => {}
                    }
                    if block % 10 == 5 {
                        feed.receive(0, &[0x90, 60, 100]);
                    } else if block % 10 == 9 {
                        feed.receive(0, &[0x80, 60, 0]);
                    }
                    fill(&mut st, &mut out, &format!("{} on {format:?}, block {block}", info.id));
                }
            }
        }
    });
}

#[test]
fn a_queued_clap_release_keeps_the_base_until_the_plugin_receives_it() {
    clap_fixture::fixture_dir();
    let mut instance = soundcraft_mix::create_instance("clap:org.soundcraft.test.gain", Some(&gain_state(0.5)), 48_000., BLOCK, 2).unwrap();
    let plugin = instance.plugin.as_mut();
    let mut reader = callback::capture_reader(plugin, 48_000., 2).unwrap();
    let index = plugin.info().params.iter().position(|p| p.id == "7").unwrap();
    plugin.publish_automation_base(index, Some(0.5));
    assert!(plugin.set_param("7", 1.5));
    assert_eq!(gain_of(plugin), 1.5);
    assert!(plugin.set_param("7", 0.5));
    plugin.publish_automation_base(index, None);
    assert_eq!(reader.save_state(), Some(gain_state(1.5)));
    assert_eq!(reader.save_base_state(), Some(gain_state(0.5)));
    assert_eq!(gain_of(plugin), 0.5);
    assert!(plugin.set_param("7", 0.75));
    assert_eq!(gain_of(plugin), 0.75);
    assert_eq!(reader.save_base_state(), Some(gain_state(0.75)));
}

#[test]
fn captured_state_restores_the_gain_under_an_unstored_lane() {
    use soundcraft_model::{AutoParam, AutomationMode, Insert};
    clap_fixture::fixture_dir();
    let (_, mut audio, tx) = tone_session();
    let mut s = audio.session.source().clone();
    let first = s.tracks[0].id;
    let second = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
    let id = "clap:org.soundcraft.test.gain";
    for (t, base) in [(first, 0.5), (second, 0.75)] {
        let track = s.track_mut(t).unwrap();
        let mut ins = Insert::new(id);
        ins.set_state_bytes(&gain_state(base));
        track.mixer.inserts[0] = Some(ins);
        track.mixer.automation_mode = AutomationMode::Read;
        track.lane_mut(&AutoParam::Plugin { slot: 0, param: "7".into() }).set_point(0, 1.5);
    }
    let mut side = Side::new(48_000.0, channel().1);
    let mut made = side.prepare(&s, &StateGenerations::new());
    let mut live = made.iter_mut().find(|p| p.track == first).unwrap().plugin.state_reader().unwrap();
    tx.send(Cmd::Session(Arc::new(s.clone()), made, None)).unwrap();
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    audio.fill(&mut [0.; 1024], 2);
    assert_eq!(live.save_state(), Some(gain_state(1.5)));
    let (routine, failed) = side.capture_states_checked();
    assert!(failed.is_empty());
    assert_eq!(routine, vec![(first, 0, gain_state(1.5)), (second, 0, gain_state(1.5))], "a routine read is the live state, with no copy made");
    let (states, failed) = side.capture_base_states_checked();
    assert!(failed.is_empty());
    assert_eq!(states, vec![(first, 0, gain_state(0.5)), (second, 0, gain_state(0.75))]);
    assert_eq!(live.save_state(), Some(gain_state(1.5)), "capture left the playing instance alone");
    let mut restored = soundcraft_mix::create_instance(id, Some(&states[0].2), 48_000., BLOCK, 2).unwrap();
    assert!(!restored.refused_state);
    assert_eq!(gain_of(restored.plugin.as_mut()), 0.5);
    s.tracks[0].automation.clear();
    let made = side.prepare(&s, &StateGenerations::new());
    tx.send(Cmd::Session(Arc::new(s), made, None)).unwrap();
    audio.fill(&mut [0.; 1024], 2);
    assert_eq!(live.save_state(), Some(gain_state(0.5)));
}

/// A hosted plugin whose id no host makes, so a copy of it can't be.
struct NoCopy {
    bases: soundcraft_dsp::AutomationBases,
    /// Where the reader finds the bases the plugin was given, to change them while it reads.
    churn: Option<Arc<Mutex<Option<soundcraft_dsp::AutomationBases>>>>,
}

static NO_COPY: soundcraft_dsp::PluginInfo = soundcraft_dsp::PluginInfo {
    id: "clap:org.soundcraft.test.nobody-makes-this",
    name: "No copy",
    short_name: "No copy",
    category: soundcraft_dsp::Category::Other,
    params: &[soundcraft_dsp::ParamInfo {
        id: "7",
        name: "Gain",
        min: 0.,
        max: 2.,
        default: 1.,
        unit: soundcraft_dsp::Unit::Ratio,
        taper: soundcraft_dsp::Taper::Linear,
        choices: &[],
        automatable: true,
    }],
    is_instrument: false,
    audiosuite: false,
};

impl Plugin for NoCopy {
    fn automation_bases(&mut self) -> Option<&mut soundcraft_dsp::AutomationBases> {
        Some(&mut self.bases)
    }
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        &NO_COPY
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
    fn state_reader(&mut self) -> Option<Box<dyn PluginStateReader>> {
        let churn = self.churn.clone();
        Some(Box::new(move || {
            if let Some(bases) = churn.as_ref().and_then(|c| c.lock().unwrap().clone()) {
                // A hold begins and ends while the bytes are written.
                bases.set(0, Some(0.5));
                bases.set(0, None);
            }
            Some(b"live".to_vec())
        }))
    }
}

/// A plugin that can't be copied must not make a save fail that a plain read gives: moves, presets and freezes would be
/// refused for as long as a lane holds one of its parameters.
#[test]
fn a_save_gives_the_live_state_of_a_plugin_that_cannot_be_copied() {
    soundcraft_clap_host::set_system_folders(false);
    let mut plugin = NoCopy { bases: Default::default(), churn: None };
    let mut reader = callback::capture_reader(&mut plugin, 48_000., 2).unwrap();
    assert_eq!(reader.save_base_state(), Some(b"live".to_vec()), "nothing is held");
    plugin.bases.set(0, Some(0.5));
    assert_eq!(reader.save_base_state(), Some(b"live".to_vec()), "held, and no copy can be made");
    assert_eq!(reader.save_state(), Some(b"live".to_vec()));
}

/// A hold that began and ended while the bytes were written leaves the same holds before and after, but the bytes can
/// have the lane's value in them.
#[test]
fn a_save_is_unread_when_a_hold_came_and_went_while_the_state_was_read() {
    let churn = Arc::new(Mutex::new(None));
    let mut plugin = NoCopy { bases: Default::default(), churn: Some(Arc::clone(&churn)) };
    let mut reader = callback::capture_reader(&mut plugin, 48_000., 2).unwrap();
    assert_eq!(reader.save_base_state(), Some(b"live".to_vec()), "no hold came");
    *churn.lock().unwrap() = Some(plugin.bases.clone());
    assert_eq!(reader.save_base_state(), None);
    assert_eq!(reader.save_state(), Some(b"live".to_vec()), "a plain read doesn't look at holds");
}

#[test]
fn a_backlog_of_ordered_edits_bounds_send_indexes_and_resumes_after_drain() {
    use soundcraft_model::{AutoParam, AutomationLane, ChannelFormat, TrackKind};
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let mut side = Side::new(48_000.0, grx);
    let mut st = AudioState::new(rx, test_shared(), Arc::new(Session::default()), 48_000.0, gtx);
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut lane = AutomationLane::new(AutoParam::SendMute(0));
    lane.points.push(soundcraft_model::AutomationPoint { at: 0, value: 1.0 });
    s.track_mut(t).unwrap().automation.push(lane);
    let s = Arc::new(s);
    let gens = StateGenerations::new();
    // A transport boundary seals the previous edit even if the callback is stalled.
    for _ in 0..soundcraft_mix::MAX_OFFERS {
        side.seal_publication();
        assert!(side.publish_session(&tx, Arc::clone(&s), &gens, None, &mut |_, read| read()));
    }
    side.seal_publication();
    let latest = Arc::new((*s).clone());
    assert!(side.publish_session(&tx, Arc::clone(&latest), &gens, None, &mut |_, read| read()));
    st.fill(&mut [0.0; 2048], 2);
    assert!(Arc::ptr_eq(&st.session, &latest));
    assert!(!st.session.is_prepared(), "the overflow snapshot must use the ordinary reader");
    assert!(side.publish_session(&tx, Arc::clone(&s), &gens, None, &mut |_, read| read()));
    st.fill(&mut [0.0; 2048], 2);
    assert!(st.session.is_prepared());
}

/// The machine slept while playing (or the app ran no frames): the first look after it must not
/// divide the few frames since the wake by the whole time asleep. A look further apart than
/// `ASIO_LOOK_GAP` starts a new window; a regularly watched slow clock is still told.
#[test]
fn a_look_after_a_long_gap_starts_the_asio_clock_window_afresh() {
    let mut seen = None;
    let start = std::time::Instant::now();
    let slow = |seen: &mut _, frames, elapsed, playing| callback::asio_clock_slow(seen, frames, start + elapsed, 48_000, playing);
    let s = std::time::Duration::from_secs;
    assert!(!slow(&mut seen, 0, s(0), true));
    assert!(!slow(&mut seen, 2_048, s(60), true), "a minute asleep: a new window, not a slow clock");
    assert!(!slow(&mut seen, 2_048 + 96_000, s(62), true), "a full window at the rate");
    let slept = seen;
    assert!(slow(&mut seen, 2_048 + 96_000 + 1_000, s(64), true), "watched every look: a slow clock is told");
    let mut seen = slept;
    assert!(!slow(&mut seen, 2_048 + 96_000 + 1_000, s(65) + s(1) / 2, true), "a look 3.5 s after the last starts afresh");
}

#[test]
fn a_reset_reopened_player_does_not_ask_the_input_for_the_chosen_rate() {
    let cfg = AudioConfig { sample_rate: Some(96_000), buffer_size: Some(256), ..AudioConfig::default() };
    let session = Arc::new(Session::default());
    let reopened = Player::reopened_after_reset(Arc::clone(&session), &cfg);
    let input = reopened.input_config(&cfg);
    assert_eq!((input.sample_rate, input.buffer_size), (None, cfg.buffer_size), "only the rate is left out");
    reopened.stop();
    drop(reopened);
    // A user's Apply or Reconnect asks for the chosen rate again.
    let opened = Player::with_config(session, &cfg);
    assert_eq!(opened.input_config(&cfg).sample_rate, cfg.sample_rate);
    opened.stop();
}

#[test]
fn an_inactive_copy_cannot_confirm_the_queued_clap_restore() {
    clap_fixture::fixture_dir();
    let mut live = soundcraft_mix::create_instance("clap:org.soundcraft.test.gain", Some(&gain_state(1.5)), 48_000., BLOCK, 2).unwrap();
    let plugin = live.plugin.as_mut();
    // The fixture refuses activation above 768 kHz. Only the temporary copy sees this rate.
    let mut reader = callback::capture_reader(plugin, 800_000., 2).unwrap();
    let index = plugin.info().params.iter().position(|p| p.id == "7").unwrap();
    plugin.publish_automation_base(index, Some(0.5));
    assert_eq!(reader.save_base_state(), None);
    assert_eq!(reader.save_state(), Some(gain_state(1.5)));
}

/// The live parameter list and the copy's can differ. Model a copy that will
/// take Mode but not the other held parameter, using the fixture's invalid ID.
#[test]
fn a_partly_accepted_copy_does_not_report_the_driven_state_as_corrected() {
    clap_fixture::fixture_dir();
    let data = gain_state(1.5);
    let mut live = soundcraft_mix::create_instance("clap:org.soundcraft.test.invalid_id", Some(&data), 48_000., BLOCK, 2).unwrap();
    let plugin = live.plugin.as_mut();
    let mut reader = callback::capture_reader(plugin, 48_000., 2).unwrap();
    let params = plugin.info().params;
    let invalid = u32::MAX.to_string();
    let refused = params.iter().position(|p| p.id == invalid).unwrap();
    let mode = params.iter().position(|p| p.id == "3").unwrap();
    plugin.publish_automation_base(refused, Some(0.5));
    assert_eq!(reader.save_base_state(), Some(data.clone()), "no accepted targets keeps the old fallback");
    plugin.publish_automation_base(mode, Some(1.0));
    assert_eq!(reader.save_base_state(), None, "only one base would be applied");
    assert_eq!(reader.save_state(), Some(data), "the live plugin is untouched");
}

#[test]
fn an_applied_base_the_copy_cannot_serialize_is_unread() {
    clap_fixture::fixture_dir();
    let data = gain_state(1.5);
    let mut control = soundcraft_mix::create_instance("clap:org.soundcraft.test.invalid_id", Some(&data), 48_000., BLOCK, 2).unwrap();
    let p = control.plugin.as_mut();
    assert_eq!(p.admit_param("3", 2.0), ParamAdmission::Accepted);
    p.process(&mut [vec![0.0; BLOCK], vec![0.0; BLOCK]], BLOCK);
    assert!(p.restored_params_applied());
    assert_eq!(p.state_reader().unwrap().save_state(), None, "the fixture fails only at serialization");
    let mut live = soundcraft_mix::create_instance("clap:org.soundcraft.test.invalid_id", Some(&data), 48_000., BLOCK, 2).unwrap();
    let plugin = live.plugin.as_mut();
    let mut reader = callback::capture_reader(plugin, 48_000., 2).unwrap();
    let mode = plugin.info().params.iter().position(|p| p.id == "3").unwrap();
    plugin.publish_automation_base(mode, Some(1.0));
    // The fixture's Mode B saves half the gain it plays.
    let expected: Vec<u8> = [0.75, 1.0].into_iter().flat_map(f64::to_le_bytes).collect();
    assert_eq!(reader.save_base_state(), Some(expected), "Mode B can be applied and serialized");
    plugin.publish_automation_base(mode, Some(2.0));
    assert_eq!(reader.save_base_state(), None, "the copy accepts Mode C but refuses to save it");
    assert_eq!(reader.save_state(), Some(data), "live state is still readable");
}

/// A record-enabled mono audio track holding a one-second clip, with an input ring set as it is
/// once the player has recorded audio: the track's input is silent, so whether the track plays
/// its clip or hears its input shows in the output.
fn armed_clip_with_input() -> (AudioState, queue::Sender<Cmd>) {
    use soundcraft_model::{ChannelFormat, Clip, SourceAudio, SourceId, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(5), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] })));
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "x", SourceId(5), 0, 0, 48_000));
    tr.mixer.record_arm = true;
    tr.mixer.input = soundcraft_model::Route::Hardware("In 1".into());
    let shared = test_shared();
    let (tx, rx) = channel();
    let st = AudioState::new(rx, shared, Arc::new(s), 48_000.0, channel().0);
    tx.send(Cmd::Input(record::InputRing::new(1, 48_000), false)).unwrap();
    tx.send(Cmd::Play { id: 1, from: 0, end: None, looped: None }).unwrap();
    (st, tx)
}

/// A MIDI-only record pass during playback (Punch Recording off, so the armed audio tracks are not
/// punched in) leaves the record-enabled audio tracks playing their clips, as they do during
/// playback without recording: only a track whose audio is recorded hears its input.
#[test]
fn a_midi_only_pass_leaves_armed_audio_tracks_playing_their_clips() {
    let (mut st, tx) = armed_clip_with_input();
    assert!(heard(&mut st, 2), "playing, the armed track plays its clip");
    // What `Player::set_recording_midi_only` sends.
    tx.send(Cmd::MidiOnlyPass).unwrap();
    tx.send(Cmd::Recording(true, 0)).unwrap();
    assert!(heard(&mut st, 2), "the MIDI-only pass does not switch it to its input");
    tx.send(Cmd::Recording(false, 0)).unwrap();
    assert!(heard(&mut st, 2), "after the pass it still plays its clip");
    // A pass that records audio switches it to its (silent) input, as before.
    tx.send(Cmd::Recording(true, 0)).unwrap();
    assert!(!heard(&mut st, 2), "a pass that records its audio monitors the input");
    tx.send(Cmd::Recording(false, 0)).unwrap();
    assert!(heard(&mut st, 2));
}

/// A direct ALSA device opens all its outputs (except the loopback card, whether named or numbered). It lists widths
/// and rates apart from each other, so when it refuses them together with `UnsupportedConfig` the narrower widths are
/// next, down to the stereo it opened before; a busy, missing or other error does not walk through narrower widths.
#[test]
fn a_direct_alsa_device_opens_its_widest_outputs_that_work() {
    use crate::devices::is_direct;
    use crate::stream::{OutputAttempt, after_open_error, first_output_started, full_width_configs, output_attempts};
    assert!(is_direct("ALSA", "hw:CARD=USB,DEV=0", "USB Audio"));
    assert!(is_direct("ALSA", "hw:CARD=2,DEV=0", "USB Audio"));
    assert!(is_direct("ALSA", "hw:1,0", "USB Audio"));
    for (id, name) in [
        ("default", "Default ALSA Output"),
        ("pipewire", "PipeWire Sound Server"),
        ("plughw:CARD=USB,DEV=0", "USB Audio"),
        ("dmix:CARD=USB,DEV=0", "USB Audio"),
        ("sysdefault:CARD=USB", "USB Audio"),
        ("hw:CARD=Loopback,DEV=0", "Loopback, Loopback PCM"),
        ("hw:CARD=2,DEV=0", "Loopback, Loopback PCM"),
        ("hw:2,0", "Loopback, Loopback PCM"),
    ] {
        assert!(!is_direct("ALSA", id, name), "{id} ({name})");
    }
    let mut interface = Vec::new();
    for format in [cpal::SampleFormat::I16, cpal::SampleFormat::I32] {
        for channels in [2, 10, 18] {
            interface.extend([range(channels, 48_000, 48_000, format), range(channels, 96_000, 96_000, format)]);
        }
    }
    let picked = full_width_configs(&interface, &[96_000, 48_000]).into_iter().map(|(c, _, format)| (c, format, None));
    let default = range(2, 48_000, 48_000, cpal::SampleFormat::I32).with_max_sample_rate();
    let attempts = output_attempts(picked, Some((default.config(), default.sample_format(), None)), None);
    // Which one opens on an interface that has `most` outputs at 96 kHz and reports UnsupportedConfig otherwise.
    let opens = |most: u16| {
        let works = |a: &OutputAttempt| {
            if a.config.sample_rate == 96_000 && a.config.channels > most {
                Err(cpal::Error::new(cpal::ErrorKind::UnsupportedConfig))
            } else {
                Ok(())
            }
        };
        first_output_started(attempts.iter().copied(), works, |()| true, after_open_error).map(|(a, ())| (a.config.channels, a.config.sample_rate))
    };
    assert_eq!(opens(18), Some((18, 96_000)));
    assert_eq!(opens(10), Some((10, 96_000)));
    assert_eq!(opens(2), Some((2, 96_000)));
    assert_eq!(opens(0), Some((2, 48_000)), "its default is the last resort");
    assert!(full_width_configs(&interface, &[44_100]).is_empty(), "no chosen rate: the default path resamples");
    // Busy or missing devices stop after the first failure instead of trying every narrower width.
    for kind in [cpal::ErrorKind::DeviceBusy, cpal::ErrorKind::DeviceNotAvailable] {
        let mut tried = Vec::new();
        let won = first_output_started(
            attempts.iter().copied(),
            |a| {
                tried.push((a.config.channels, a.config.sample_rate));
                Err::<(), _>(cpal::Error::new(kind))
            },
            |()| true,
            after_open_error,
        );
        assert_eq!(won, None, "{kind:?}");
        assert_eq!(tried, vec![(18, 96_000)], "{kind:?}");
    }
    // Other errors skip narrower picked widths while still allowing the device's default.
    let mut tried = Vec::new();
    let won = first_output_started(
        attempts.iter().copied(),
        |a| {
            tried.push((a.config.channels, a.config.sample_rate));
            if a.default { Ok(()) } else { Err(cpal::Error::new(cpal::ErrorKind::BackendError)) }
        },
        |()| true,
        after_open_error,
    );
    assert_eq!(won.map(|(a, ())| (a.config.channels, a.config.sample_rate)), Some((2, 48_000)));
    assert_eq!(tried, vec![(18, 96_000), (2, 48_000)]);
}

/// The outputs the player found no device for reach the mix with the next block: it hears the
/// AFL/PFL path only where all of it plays.
#[test]
fn the_unplayable_outputs_reach_the_mix_with_the_next_block() {
    let (mut st, _tx, _ring, _s, _t) = monitor_session(48_000, 48_000);
    st.shared.unplayable[0].store(0b1100, Ordering::Relaxed);
    let mut out = vec![0.0f32; 512 * 2];
    st.fill_part(&mut out, 2, 512);
    assert_eq!(st.mix.unplayable_outputs()[0], 0b1100);
    st.shared.unplayable[0].store(0, Ordering::Relaxed);
    st.fill_part(&mut out, 2, 512);
    assert_eq!(st.mix.unplayable_outputs()[0], 0);
}

/// A click on a track, played out through a cable into the input and recorded, lands within 1 ms of
/// itself, from the smallest device buffers to the largest.
#[test]
fn a_click_recorded_through_a_cable_lands_on_itself() {
    use std::time::{Duration, Instant};
    const RATE: f64 = 48_000.0;
    const CLICK: usize = 12_000;
    let frames = |n: usize| Duration::from_secs_f64(n as f64 / RATE);
    for buffer in [32, 64, 256, 1_024, 4_096] {
        for start in [0, 9_600] {
            let mut click = vec![0.0; 48_000];
            click[CLICK] = 1.0;
            let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![click; 2]);
            // The device's own delays, in frames: a double buffer out, one buffer and its converter in.
            let (out_delay, in_delay) = (2 * buffer + 41, buffer + 23);
            st.shared.output_latency.observe(Some(frames(out_delay)), buffer, 48_000);
            // `start_recording` from stop.
            st.shared.heard.begin_record();
            tx.send(Cmd::Recording(true, 0)).unwrap();
            tx.send(Cmd::Play { id: 1, from: start, end: None, looped: None }).unwrap();
            let t0 = Instant::now() + Duration::from_secs(1);
            // What the cable carries: the output's frames, each as long after its callback as the device says.
            let mut cable = vec![0.0f32; out_delay];
            for k in 0..24_000usize.div_ceil(buffer) {
                st.callback_at = Some(t0 + frames(k * buffer));
                let mut out = vec![0.0; buffer * 2];
                st.fill(&mut out, 2);
                cable.extend(out.as_chunks::<2>().0.iter().map(|f| f[0]));
            }
            // The input was already running: its first block of the take came in with the first output callback.
            let captured = latency::Moment { at: t0 - frames(in_delay), clock: None };
            let take: Vec<f32> = std::iter::repeat_n(0.0, in_delay).chain(cable).collect();

            let (heard, output) = st.shared.heard.take_start_heard(start as f64, RATE, None, Some(captured), Some(frames(in_delay))).unwrap();
            let round_trip = output.map(|o| o + frames(in_delay));
            let offset = latency::placement_offset(heard, captured, RATE, round_trip);
            let at = take.iter().position(|x| x.abs() > 0.1).expect("the click is in the take");
            let off = start - offset + at as i64 - CLICK as i64;
            assert!(off.abs() < 48, "buffers of {buffer} from {start}: the click lands {off} samples off");
        }
    }
}

/// The same cable into another device, whose clock runs apart from the output's: a click near the end
/// of the song still lands within 1 ms of itself.
#[test]
fn a_late_click_recorded_by_another_device_lands_on_itself() {
    use std::time::{Duration, Instant};
    const RATE: f64 = 48_000.0;
    const SECONDS: usize = 40;
    const CLICK: usize = (SECONDS - 2) * 48_000;
    for (buffer, ppm) in [(256usize, 300.0), (1_024, -300.0)] {
        let frames = |n: f64| Duration::from_secs_f64(n / RATE);
        let mut click = vec![0.0; SECONDS * 48_000];
        click[CLICK] = 1.0;
        let (mut st, tx) = audio_output_state_and_commands(soundcraft_model::ChannelFormat::Stereo, vec![click; 2]);
        let (out_delay, in_delay) = (2 * buffer + 41, buffer + 23);
        st.shared.output_latency.observe(Some(frames(out_delay as f64)), buffer, 48_000);
        st.shared.heard.begin_record();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        tx.send(Cmd::Play { id: 1, from: 0, end: None, looped: None }).unwrap();
        let t0 = Instant::now() + Duration::from_secs(1);
        let path = std::env::temp_dir().join(format!("soundcraft-late-click-{buffer}-{}.wav", std::process::id()));
        let files = record::TakeFiles {
            create_parent: true,
            samples: u64::MAX,
            part: |first, _| first.to_path_buf(),
            header: |_, rate, channels, frames| craft_audio::wav_float_header(rate, channels, frames).map_err(std::io::Error::other),
        };
        let mut recorder = record::Recorder::without_device(48_000, 1);
        recorder.follow(Some((Arc::clone(&st.shared.output_latency.clock), 48_000)));
        recorder.arm(vec![(TrackId(1), vec![0], path.clone())], files).unwrap();
        let input = recorder.test_input();
        // The input takes a frame of the cable every `step` frames of the output.
        let step = 1.0 / (1.0 + ppm * 1e-6);
        let mut cable = vec![0.0f32; out_delay];
        let (mut captured_frames, mut block) = (0usize, Vec::new());
        for k in 0..(SECONDS * 48_000).div_ceil(buffer) {
            let begins = t0 + frames((k * buffer) as f64);
            st.callback_at = Some(begins);
            let mut out = vec![0.0; buffer * 2];
            st.fill(&mut out, 2);
            cable.extend(out.as_chunks::<2>().0.iter().map(|f| f[0]));
            // What the input has captured of it by now, a block at a time.
            while (captured_frames + buffer) as f64 * step <= (k * buffer) as f64 {
                let delivered = t0 + frames((captured_frames + buffer) as f64 * step);
                block.clear();
                block.extend((captured_frames..captured_frames + buffer).map(|n| {
                    let at = n as f64 * step - in_delay as f64;
                    let (i, part) = (at.floor(), at.fract() as f32);
                    let frame = |i: f64| if i < 0.0 { 0.0 } else { cable.get(i as usize).copied().unwrap_or(0.0) };
                    frame(i) * (1.0 - part) + frame(i + 1.0) * part
                }));
                input.call(&block, delivered);
                captured_frames += buffer;
            }
        }
        let told = st.shared.output_latency.clock.read().and_then(|t| t.latency);
        assert_eq!(told, st.shared.output_latency.last_report(), "a change of the latency is told from a gap by it");
        let (_, problem) = recorder.finish();
        assert_eq!(problem, None);
        let take = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap().1.channels.remove(0);
        let _ = std::fs::remove_file(&path);
        let captured = latency::Moment { at: t0 - frames(in_delay as f64), clock: None };
        let (heard, output) = st.shared.heard.take_start_heard(0.0, RATE, None, Some(captured), Some(frames(in_delay as f64))).unwrap();
        let offset = latency::placement_offset(heard, captured, RATE, output.map(|o| o + frames(in_delay as f64)));
        let at = (0..take.len()).max_by(|a, b| take[*a].total_cmp(&take[*b])).unwrap();
        let off = at as i64 - offset - CLICK as i64;
        assert!(take[at] > 0.3 && off.abs() < 48, "buffers of {buffer}, {ppm} ppm: the click lands {off} samples off");
    }
}

/// Counts the `process` and `flush` calls of a hosted plugin; `wants_flush` is its pending editor
/// edit (consumed by `flush` or `process`). `flush` counts the flushes that answered it, `invoked`
/// every call. `in_call` catches a `flush` and a `process` that overlap.
#[derive(Default)]
struct Calls {
    process: std::sync::atomic::AtomicUsize,
    flush: std::sync::atomic::AtomicUsize,
    invoked: std::sync::atomic::AtomicUsize,
    wants_flush: AtomicBool,
    in_call: AtomicBool,
}

/// A hosted plugin wrapping `inner` that records its calls in `calls`.
struct Flusher {
    inner: Box<dyn soundcraft_dsp::Plugin>,
    calls: Arc<Calls>,
}

impl soundcraft_dsp::Plugin for Flusher {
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
    /// Counts the call, clears the pending want and processes through the wrapped plugin; asserts it
    /// does not overlap `flush`.
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        assert!(!self.calls.in_call.swap(true, Ordering::SeqCst), "process overlapped another call");
        self.calls.process.fetch_add(1, Ordering::Relaxed);
        // Like a CLAP plugin, applying its edit here answers the request.
        self.calls.wants_flush.store(false, Ordering::Relaxed);
        self.inner.process(io, frames);
        self.calls.in_call.store(false, Ordering::SeqCst);
    }
    /// Counts the call, and as answered only if an edit was wanted, which it consumes; asserts it
    /// does not overlap `process`.
    fn flush(&mut self) {
        assert!(!self.calls.in_call.swap(true, Ordering::SeqCst), "flush overlapped another call");
        self.calls.invoked.fetch_add(1, Ordering::Relaxed);
        if self.calls.wants_flush.swap(false, Ordering::Relaxed) {
            self.calls.flush.fetch_add(1, Ordering::Relaxed);
        }
        self.calls.in_call.store(false, Ordering::SeqCst);
    }
}

impl Calls {
    /// Number of `process` calls.
    fn processes(&self) -> usize {
        self.process.load(Ordering::Relaxed)
    }
    /// Number of `flush` calls that found an edit to answer.
    fn flushes(&self) -> usize {
        self.flush.load(Ordering::Relaxed)
    }
    /// Number of `flush` calls, with or without an edit to answer.
    fn invocations(&self) -> usize {
        self.invoked.load(Ordering::Relaxed)
    }
    /// Gives the plugin an editor edit to flush.
    fn want(&self) {
        self.wants_flush.store(true, Ordering::Relaxed);
    }
}

/// A stereo audio track with two `Flusher` inserts (`clap:test.flush`), the callback state that
/// plays it, and the counters of both inserts. `bypass` bypasses the second one.
fn flush_rig(arm: bool, bypass: bool) -> (AudioState, Sender<Cmd>, Arc<Shared>, [Arc<Calls>; 2]) {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    for slot in 0..2 {
        s.track_mut(t).unwrap().mixer.inserts[slot] = Some(Insert::new("clap:test.flush"));
    }
    s.track_mut(t).unwrap().mixer.record_arm = arm;
    s.track_mut(t).unwrap().mixer.input_monitor = arm;
    s.track_mut(t).unwrap().mixer.inserts[1].as_mut().unwrap().bypass = bypass;
    let shared = test_shared();
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(soundcraft_model::Session::default()), 48_000.0, channel().0);
    let calls = [Arc::new(Calls::default()), Arc::new(Calls::default())];
    let instances = calls
        .iter()
        .enumerate()
        .map(|(slot, c)| {
            let mut inner = soundcraft_dsp::create("gain").unwrap();
            inner.prepare(48_000.0, BLOCK, 2);
            PreparedInstance {
                track: t,
                slot,
                id: "clap:test.flush".into(),
                ch: 2,
                plugin: Box::new(Flusher { inner, calls: Arc::clone(c) }),
                values: None,
            }
        })
        .collect();
    tx.send(Cmd::Session(Arc::new(s), instances, None)).unwrap();
    st.fill(&mut vec![0.0f32; 256], 2);
    (st, tx, shared, calls)
}

/// With the transport stopped, a requested flush is answered once without processing or sound.
#[test]
fn stopped_transport_serves_flush_requests() {
    let (mut st, _tx, shared, calls) = flush_rig(false, false);
    assert!(!shared.playing.load(Ordering::Relaxed));
    assert_eq!((calls[0].processes(), calls[0].flushes()), (0, 0), "placed, nothing happened yet");
    calls[0].want();
    // Pre-filled with garbage: the stopped output must still be zeroed.
    let mut out = vec![1.0f32; 2 * 256];
    st.fill(&mut out, 2);
    assert_eq!(calls[0].flushes(), 1, "the request is answered although nothing plays");
    assert_eq!(calls[0].processes(), 0, "without processing any audio");
    assert!(out.iter().all(|x| *x == 0.0), "and without a sound");
    st.fill(&mut out, 2);
    assert_eq!(calls[0].flushes(), 1, "once per request");
    assert_eq!((calls[1].flushes(), calls[1].processes()), (0, 0), "a plugin that did not ask is left alone");
}

/// While playing, `process` answers the request and no `flush` call is made.
#[test]
fn playing_does_not_flush_because_processing_answers() {
    let (mut st, tx, _shared, calls) = flush_rig(false, false);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    calls[0].want();
    let mut out = vec![0.0f32; 2 * 256];
    let before = calls[0].invocations();
    st.fill(&mut out, 2);
    assert!(calls[0].processes() > 0, "playing processes");
    assert_eq!(calls[0].invocations(), before, "and process() applied the edit, no flush call");
}

/// While playing, a bypassed insert is not processed, so it is flushed; the active one beside it
/// is left to `process`.
#[test]
fn playing_flushes_only_the_bypassed_insert() {
    let (mut st, tx, _shared, calls) = flush_rig(false, true);
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    let mut out = vec![0.0f32; 2 * 256];
    st.fill(&mut out, 2);
    calls.iter().for_each(|c| c.want());
    let active = calls[0].invocations();
    st.fill(&mut out, 2);
    assert_eq!((calls[0].invocations() - active, calls[0].flushes()), (0, 0), "active: process answers");
    assert_eq!((calls[1].flushes(), calls[1].processes()), (1, 0), "bypassed: flushed");
}

/// Input monitoring with the transport stopped: `process` answers the requests of the plugins it
/// renders, which are never flushed; an idle (bypassed) one beside them still is.
#[test]
fn monitoring_but_stopped_still_flushes() {
    let (mut st, tx, shared, calls) = flush_rig(true, true);
    let ring = record::InputRing::new(2, 48_000);
    tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
    ring.push(&[0.5; 4096]);
    calls.iter().for_each(|c| c.want());
    let mut out = vec![0.0f32; 2 * 256];
    let (p0, i0) = (calls[0].processes(), calls[0].invocations());
    st.fill(&mut out, 2);
    assert!(!shared.playing.load(Ordering::Relaxed));
    assert!(calls[0].processes() > p0, "monitored: processed");
    assert_eq!(calls[0].invocations(), i0, "monitored: no flush, which would restart it");
    assert_eq!((calls[1].flushes(), calls[1].processes()), (1, 0), "idle: flushed");
}

/// Over alternating play and stop blocks, each stopped request gets exactly one flush and no
/// process, and each playing block processes without flushing.
#[test]
fn alternating_play_and_stop_answers_each_stopped_request_once_and_never_flushes_playing() {
    let (mut st, tx, _shared, calls) = flush_rig(false, false);
    let mut out = vec![0.0f32; 2 * 256];
    for i in 0..40 {
        let stopping = i % 2 == 1;
        if stopping {
            tx.send(Cmd::Stop).unwrap();
        } else {
            tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        }
        calls[0].want();
        calls[1].want();
        let before: Vec<(usize, usize, usize)> = calls.iter().map(|c| (c.flushes(), c.processes(), c.invocations())).collect();
        st.fill(&mut out, 2);
        for (c, (f, p, i)) in calls.iter().zip(before) {
            if stopping {
                assert_eq!((c.flushes() - f, c.processes() - p), (1, 0), "stopped: one flush, no process");
            } else {
                assert_eq!(c.invocations() - i, 0, "playing: process answers the request, no flush");
                assert!(c.processes() > p, "playing: processed");
            }
        }
    }
}

/// A stopped engine with two instrument tracks whose instruments are `Flusher`s
/// (`clap:test.flush`): the first record-armed, so that with a MIDI feed with one open port it
/// plays live MIDI while stopped, the second idle. Also its command sender and their counters.
fn flush_instrument_rig() -> (AudioState, Sender<Cmd>, [Arc<Calls>; 2]) {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let calls = [Arc::new(Calls::default()), Arc::new(Calls::default())];
    let mut instances = Vec::new();
    for (c, armed) in calls.iter().zip([true, false]) {
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        tr.instrument = Some(Insert::new("clap:test.flush"));
        tr.mixer.record_arm = armed;
        let mut inner = soundcraft_dsp::create("gain").unwrap();
        inner.prepare(48_000.0, BLOCK, 2);
        instances.push(PreparedInstance {
            track: t,
            slot: soundcraft_mix::INSTRUMENT_SLOT,
            id: "clap:test.flush".into(),
            ch: 2,
            plugin: Box::new(Flusher { inner, calls: Arc::clone(c) }),
            values: None,
        });
    }
    let shared = test_shared();
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, shared, Arc::new(soundcraft_model::Session::default()), 48_000.0, channel().0);
    let feed = Arc::new(midi::MidiFeed::default());
    feed.set_connected(1);
    tx.send(Cmd::Midi(feed)).unwrap();
    tx.send(Cmd::Session(Arc::new(s), instances, None)).unwrap();
    st.fill(&mut vec![0.0f32; 256], 2);
    (st, tx, calls)
}

/// A stopped transport still renders a MIDI-thru instrument track (#493): `process` answers its
/// requests and it is never flushed, so never taken out of processing. The idle instrument beside
/// it is flushed, and so is the first one, once, when the keyboard goes and it is not rendered.
#[test]
fn midi_thru_instrument_while_stopped_is_flushed_once_and_never_overlaps_process() {
    let (mut st, tx, [thru, idle]) = flush_instrument_rig();
    let (p0, i0) = (thru.processes(), thru.invocations());
    assert!(p0 > 0, "the MIDI-thru instrument is rendered while stopped");
    let mut out = vec![0.0f32; 2 * 256];
    thru.want();
    idle.want();
    st.fill(&mut out, 2);
    assert!(thru.processes() > p0, "the render processes the monitored instrument");
    assert_eq!((idle.flushes(), idle.processes()), (1, 0), "the idle one is flushed");
    for _ in 0..8 {
        st.fill(&mut out, 2);
    }
    assert_eq!(thru.invocations(), i0, "the monitored instrument is never flushed");
    assert_eq!(idle.flushes(), 1, "no new request, no new flush");
    // A feed with no open port: nothing plays live, so nothing is rendered.
    tx.send(Cmd::Midi(Arc::new(midi::MidiFeed::default()))).unwrap();
    st.fill(&mut out, 2);
    let (p1, f1) = (thru.processes(), thru.flushes());
    thru.want();
    st.fill(&mut out, 2);
    st.fill(&mut out, 2);
    assert_eq!((thru.flushes() - f1, thru.processes() - p1), (1, 0), "no longer rendered: flushed once");
}

/// A hosted plugin whose own editor can move its gain: `flush` or `process` applies the pending
/// edit, as a CLAP plugin does, and `process` notes the gain it ran at (`ran_at`, f32 bits).
struct Knob {
    inner: Box<dyn soundcraft_dsp::Plugin>,
    edit: Arc<Mutex<Option<f32>>>,
    ran_at: Arc<AtomicU32>,
}

impl Knob {
    /// Applies the editor's pending edit, if any.
    fn apply_edit(&mut self) {
        if let Some(v) = self.edit.lock().unwrap().take() {
            self.inner.set_param("gain", v);
        }
    }
}

impl soundcraft_dsp::Plugin for Knob {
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
    /// Applies a pending edit, notes the gain and processes.
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.apply_edit();
        self.ran_at.store(self.inner.param("gain").unwrap().to_bits(), Ordering::Relaxed);
        self.inner.process(io, frames);
    }
    /// Applies a pending edit.
    fn flush(&mut self) {
        self.apply_edit();
    }
}

/// A stopped engine playing `s`, with a `Knob` (`clap:test.knob`) adopted for `slot` of `track`:
/// its sender, its editor's pending edit and the gain it last ran at.
fn knob_rig(
    s: &soundcraft_model::Session,
    track: soundcraft_model::TrackId,
    slot: usize,
) -> (AudioState, Sender<Cmd>, Arc<Mutex<Option<f32>>>, Arc<AtomicU32>) {
    let shared = test_shared();
    let (tx, rx) = channel();
    let mut st = AudioState::new(rx, shared, Arc::new(soundcraft_model::Session::default()), 48_000.0, channel().0);
    let edit = Arc::new(Mutex::new(None));
    let ran_at = Arc::new(AtomicU32::new(f32::NAN.to_bits()));
    let mut inner = soundcraft_dsp::create("gain").unwrap();
    inner.prepare(48_000.0, BLOCK, 2);
    let plugin = Box::new(Knob { inner, edit: Arc::clone(&edit), ran_at: Arc::clone(&ran_at) });
    let instance = PreparedInstance { track, slot, id: "clap:test.knob".into(), ch: 2, plugin, values: None };
    tx.send(Cmd::Session(Arc::new(s.clone()), vec![instance], None)).unwrap();
    st.fill(&mut vec![0.0f32; 512], 2);
    (st, tx, edit, ran_at)
}

/// An edit made in the plugin's editor, stored in the session and then undone, is undone in the
/// plugin too: with the transport stopped, and for a bypassed insert during playback, neither of
/// which `render` sends values to. Sessions arrive as a publication (`Cmd::Publish`, as in the
/// app) or as `Cmd::Session`.
#[test]
fn undoing_an_editor_edit_reaches_a_plugin_that_is_not_processed() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    for (bypass, published) in [(false, false), (true, false), (false, true), (true, true)] {
        let new_session = |s: soundcraft_model::Session| {
            if published {
                Cmd::Publish(Arc::new(Mutex::new(callback::Publication::bringing(Arc::new(s), Vec::new()))))
            } else {
                Cmd::Session(Arc::new(s), Vec::new(), None)
            }
        };
        let mut a = soundcraft_model::Session::default();
        let t = a.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let mut ins = Insert::new("clap:test.knob");
        ins.params.insert("gain".into(), -6.0);
        a.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        let (mut st, tx, edit, ran_at) = knob_rig(&a, t, 0);
        let mut out = vec![0.0f32; 512];
        // One callback, after the command if there is one.
        let mut callback = |c: Option<Cmd>| {
            if let Some(c) = c {
                tx.send(c).unwrap();
            }
            st.fill(&mut out, 2);
        };
        let ran = || f32::from_bits(ran_at.load(Ordering::Relaxed));
        let play = || Cmd::Play { id: 0, from: 0, end: None, looped: None };
        callback(Some(play()));
        assert_eq!(ran(), -6.0);
        // The plugin is now not processed: the transport is stopped, or the insert bypassed.
        let mut idle = a.clone();
        idle.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = bypass;
        if bypass {
            callback(Some(new_session(idle.clone())));
        } else {
            callback(Some(Cmd::Stop));
        }
        let mut edited = idle.clone();
        edited.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert("gain".into(), -24.0);
        *edit.lock().unwrap() = Some(-24.0);
        // The flush, then the session with the edit (the UI stores it), then Undo.
        callback(None);
        assert!(edit.lock().unwrap().is_none(), "bypass {bypass}, published {published}: the flush took the edit");
        callback(Some(new_session(edited)));
        callback(Some(new_session(idle)));
        callback(Some(if bypass { new_session(a.clone()) } else { play() }));
        assert_eq!(ran(), -6.0, "bypass {bypass}, published {published}: the plugin runs at the undone value");
    }
}

/// A hosted instrument as `mix.instrument` stores it (no values) that has not rendered yet keeps
/// an edit flushed while stopped when playback starts.
#[test]
fn a_new_hosted_instrument_keeps_an_edit_made_before_its_first_block() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.knob"));
    let (mut st, tx, edit, ran_at) = knob_rig(&s, t, soundcraft_mix::INSTRUMENT_SLOT);
    assert!(f32::from_bits(ran_at.load(Ordering::Relaxed)).is_nan(), "not rendered yet");
    let mut out = vec![0.0f32; 512];
    *edit.lock().unwrap() = Some(-24.0);
    st.fill(&mut out, 2);
    assert!(edit.lock().unwrap().is_none(), "flushed while stopped");
    tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
    st.fill(&mut out, 2);
    assert_eq!(f32::from_bits(ran_at.load(Ordering::Relaxed)), -24.0);
}
