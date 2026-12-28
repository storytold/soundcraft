//! Audio device selection: which audio system (cpal host), output and input device, sample rate
//! and buffer size to open. The choice is per machine (the app keeps it with its preferences, not
//! in sessions). Anything that cannot be honoured falls back to the system default: a device that
//! is unplugged, a rate or buffer size the device does not offer.

use cpal::traits::{DeviceTrait, HostTrait};

/// Rates offered when a device supports them (any rate inside a supported range is possible, but
/// these are the ones interfaces actually run at).
pub const STANDARD_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
/// Buffer sizes offered when the device reports a range that contains them.
pub const STANDARD_BUFFERS: [u32; 9] = [32, 64, 128, 256, 512, 1024, 2048, 4096, 8192];

/// Sample formats the streams convert to and from, best first (ASIO drivers usually run in
/// 32-bit integers, WASAPI and Core Audio in float).
pub(crate) const FORMATS: [cpal::SampleFormat; 3] = [cpal::SampleFormat::F32, cpal::SampleFormat::I32, cpal::SampleFormat::I16];

/// Preference of a sample format (lower is better); `None` when it is not supported.
pub(crate) fn format_rank(f: cpal::SampleFormat) -> Option<usize> {
    FORMATS.iter().position(|x| *x == f)
}

/// The user's audio device choice. Every field is optional: `None` means "the system default".
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    /// Audio system (cpal host name: "WASAPI", "ASIO", "CoreAudio", "ALSA", "JACK", ...).
    pub system: Option<String>,
    pub output: Option<String>,
    pub input: Option<String>,
    /// Device sample rate; the mix resamples when it differs from the session's.
    pub sample_rate: Option<u32>,
    /// Device buffer in frames.
    pub buffer_size: Option<u32>,
}

/// One device as the settings window lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DeviceInfo {
    pub name: String,
    pub is_default: bool,
    /// Most channels any usable configuration offers.
    pub max_channels: u16,
    /// Standard rates the device accepts (in a format the streams convert).
    pub sample_rates: Vec<u32>,
    /// Buffer range the device reports (`None` when it does not say).
    pub buffer_min: Option<u32>,
    pub buffer_max: Option<u32>,
}

impl DeviceInfo {
    /// Standard buffer sizes inside the device's range (all of them when the range is unknown).
    pub fn buffer_sizes(&self) -> Vec<u32> {
        STANDARD_BUFFERS.iter().copied().filter(|b| self.buffer_min.is_none_or(|m| *b >= m) && self.buffer_max.is_none_or(|m| *b <= m)).collect()
    }
}

/// An audio system and its devices.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AudioSystem {
    pub name: String,
    pub is_default: bool,
    pub outputs: Vec<DeviceInfo>,
    pub inputs: Vec<DeviceInfo>,
}

/// The device's user-facing name. cpal 0.18 removed `DeviceTrait::name()` in favour of the
/// structured `description()`; `Display` for a device also formats that name but reports a
/// formatting error (which `to_string` would turn into a panic), so keep the fallible call here.
pub(crate) fn device_name(d: &cpal::Device) -> Option<String> {
    d.description().ok().map(|description| description.name().to_owned())
}

/// Describe one cpal device as [`DeviceInfo`], or return `None` when its name or supported configurations cannot be
/// read. Only formats the playback path can convert are considered.
fn describe(d: &cpal::Device, default_name: Option<&str>, output: bool) -> Option<DeviceInfo> {
    let name = device_name(d)?;
    let ranges: Vec<cpal::SupportedStreamConfigRange> = if output {
        d.supported_output_configs().ok()?.filter(|c| format_rank(c.sample_format()).is_some()).collect()
    } else {
        d.supported_input_configs().ok()?.filter(|c| format_rank(c.sample_format()).is_some()).collect()
    };
    let max_channels = ranges.iter().map(cpal::SupportedStreamConfigRange::channels).max().unwrap_or(0);
    let sample_rates = STANDARD_RATES.iter().copied().filter(|r| ranges.iter().any(|c| c.contains_rate(*r))).collect();
    let (mut buffer_min, mut buffer_max) = (None::<u32>, None::<u32>);
    for c in &ranges {
        if let cpal::SupportedBufferSize::Range { min, max } = c.buffer_size() {
            buffer_min = Some(buffer_min.map_or(*min, |m| m.min(*min)));
            buffer_max = Some(buffer_max.map_or(*max, |m| m.max(*max)));
        }
    }
    Some(DeviceInfo { is_default: default_name == Some(name.as_str()), name, max_channels, sample_rates, buffer_min, buffer_max })
}

/// Every audio system on this machine with its devices. Enumerating can take a moment (some
/// systems probe each device): call it when the settings window opens, not every frame.
pub fn audio_systems() -> Vec<AudioSystem> {
    let default_id = cpal::default_host().id();
    cpal::available_hosts()
        .into_iter()
        .filter_map(|id| {
            let host = cpal::host_from_id(id).ok()?;
            let def_out = host.default_output_device().as_ref().and_then(device_name);
            let def_in = host.default_input_device().as_ref().and_then(device_name);
            let outputs = host.output_devices().map(|ds| ds.filter_map(|d| describe(&d, def_out.as_deref(), true)).collect()).unwrap_or_default();
            let inputs = host.input_devices().map(|ds| ds.filter_map(|d| describe(&d, def_in.as_deref(), false)).collect()).unwrap_or_default();
            Some(AudioSystem { name: id.name().to_string(), is_default: id == default_id, outputs, inputs })
        })
        .collect()
}

/// True when a cpal error means the stream is dead and only a rebuild can restore audio. cpal 0.18
/// reports every operation through one [`cpal::Error`]: `DeviceNotAvailable` means the device went
/// away, and `StreamInvalidated` explicitly requires the stream to be rebuilt. SoundCraft has no
/// in-place rebuild, so both map to the existing actionable "reconnect audio device" trouble
/// instead of leaving a dead stream silently logging. A rerouted default device
/// (`DeviceChanged`) keeps playing, and an xrun is transient, so neither is a lost stream.
/// `HostUnavailable`, `DeviceBusy` and `BackendError` stay log-only until their retry/rebuild
/// policies exist.
pub(crate) fn stream_lost(e: &cpal::Error) -> bool {
    // ErrorKind is non-exhaustive; an equality test avoids a wildcard match arm.
    let kind = e.kind();
    kind == cpal::ErrorKind::DeviceNotAvailable || kind == cpal::ErrorKind::StreamInvalidated
}

/// The device's configuration at `sample_rate` in the best sample format these streams convert.
/// cpal 0.18 ranks `I24` (and `F64`) above `I16` when it picks a default configuration, so a
/// default alone can name a format the callbacks do not decode; this looks for the same rate in a
/// format [`FORMATS`] holds. The exact channel count is preferred; when the device offers none in
/// a usable format at that rate (for example only an 8-channel F32 stream), the closest available
/// channel count is used instead. Both callbacks fold or copy channels, so a wider or narrower
/// device stream is better than falling back to the silent clock. Callers pass a requested count
/// of at least 2 for output; input may ask for mono.
pub(crate) fn supported_format_config(
    configs: &[cpal::SupportedStreamConfigRange],
    sample_rate: u32,
    channels: u16,
) -> Option<cpal::SupportedStreamConfig> {
    let usable = || configs.iter().filter(|c| c.contains_rate(sample_rate)).filter_map(|c| format_rank(c.sample_format()).map(|rank| (rank, c)));
    // Exact count first, then the nearest count (more channels breaks the tie).
    let exact = usable().filter(|(_, c)| c.channels() == channels).min_by_key(|(rank, _)| *rank);
    let best = exact.or_else(|| {
        usable().min_by_key(|(rank, c)| {
            let distance = c.channels().abs_diff(channels);
            (*rank, distance, std::cmp::Reverse(c.channels()))
        })
    });
    best.and_then(|(_, c)| c.try_with_sample_rate(sample_rate))
}

/// The chosen audio system, else the default one.
pub(crate) fn host(cfg: &AudioConfig) -> cpal::Host {
    cfg.system
        .as_deref()
        .and_then(|want| cpal::available_hosts().into_iter().find(|id| id.name().eq_ignore_ascii_case(want)))
        .and_then(|id| cpal::host_from_id(id).ok())
        .unwrap_or_else(|| {
            if let Some(s) = &cfg.system {
                log::warn!("audio system `{s}` is not available; using the default");
            }
            cpal::default_host()
        })
}

/// The named output (or input) device of `host`, else its default device.
pub(crate) fn device(host: &cpal::Host, name: Option<&str>, output: bool) -> Option<cpal::Device> {
    if let Some(want) = name {
        let found = if output { host.output_devices().ok() } else { host.input_devices().ok() }
            .and_then(|mut ds| ds.find(|d| device_name(d).as_deref() == Some(want)));
        if found.is_some() {
            return found;
        }
        log::warn!("audio device `{want}` is not available; using the default");
    }
    if output { host.default_output_device() } else { host.default_input_device() }
}

/// The buffer to request: the chosen size when the device's range allows it, else the default.
pub(crate) fn buffer_size(want: Option<u32>, supported: &cpal::SupportedBufferSize) -> cpal::BufferSize {
    match (want, supported) {
        (Some(n), cpal::SupportedBufferSize::Range { min, max }) if (*min..=*max).contains(&n) => cpal::BufferSize::Fixed(n),
        // The device does not say: ask anyway (cpal reports an error if it cannot, and the caller
        // falls back to the default).
        (Some(n), cpal::SupportedBufferSize::Unknown) if (16..=8192).contains(&n) => cpal::BufferSize::Fixed(n),
        _ => cpal::BufferSize::Default,
    }
}

/// Buffer sizes Core Audio devices ran at before SoundCraft first set one, by device id; `None`
/// when that size could not be read before the first fixed size.
static DEFAULT_BUFFERS: DefaultBuffers = std::sync::Mutex::new(Vec::new());

/// What is remembered for one device in [`DEFAULT_BUFFERS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Remembered {
    /// The probe is running. `raced` is set when another open at a fixed size went ahead
    /// meanwhile, so the probe may have read that size.
    Probing { raced: bool },
    /// The size read before the first fixed size, or `None` when it could not be read.
    Known(Option<u32>),
}

/// The remembered buffer sizes by device id; the lock is never held while a probe runs.
type DefaultBuffers = std::sync::Mutex<Vec<(String, Remembered)>>;

fn lock_known(known: &DefaultBuffers) -> std::sync::MutexGuard<'_, Vec<(String, Remembered)>> {
    known.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The device's own default buffer when SoundCraft has to ask for it by size, so that choosing
/// the default after a fixed size goes back to it; `None` when cpal's `BufferSize::Default` is
/// enough.
///
/// Core Audio keeps a buffer size set on a device for the rest of the process, and cpal opens a
/// `BufferSize::Default` stream without setting one (RustAudio/cpal#1427), so the last fixed size
/// would stay. Before the first fixed size is set on a Core Audio device, `probe` reads the size
/// it runs at, which is remembered for this run. The probe builds a device stream, which may never
/// return (#2222), so it runs without the lock held, and on a thread of its own that is waited for
/// at most [`PROBE_LIMIT`]: a probe that has not answered by then leaves no size remembered for the
/// device, and the open goes on with the sizes it has. Opens of other devices do not wait for it.
pub(crate) fn default_buffer(device: &cpal::Device, want: cpal::BufferSize, probe: impl FnOnce() -> Option<u32> + Send + 'static) -> Option<u32> {
    let id = device.id().ok()?;
    remember_for_host(id.host().name(), &DEFAULT_BUFFERS, &id.to_string(), want, within(PROBE_LIMIT, probe))
}

/// How long an open waits for the probe that reads a device's own buffer size. Core Audio opens a
/// cold device in about half a second; a stuck audio system does not answer at all.
const PROBE_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// `probe` run on a thread of its own, waited for up to `limit`: `None` when it has not answered
/// by then, when it panicked, or when the thread could not be started. The probe is never run on
/// the calling thread, and a probe that answers late is dropped: by then the open has set a fixed
/// size on the device, which the late probe may have read.
fn within(limit: std::time::Duration, probe: impl FnOnce() -> Option<u32> + Send + 'static) -> impl FnOnce() -> Option<u32> {
    move || {
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().name("audio-buffer-probe".into()).spawn(move || {
            // The receiver is gone when the answer is late.
            let _ = tx.send(probe());
        });
        if let Err(e) = spawned {
            log::warn!("cannot start the audio buffer probe: {e}");
            return None;
        }
        match rx.recv_timeout(limit) {
            Ok(size) => size,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                log::warn!("the audio device's own buffer size was not read within {limit:?}; the default is not restored by size");
                None
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
        }
    }
}

/// Whether `host` (a cpal host name, `HostId::name`) keeps a buffer size set on a device for the
/// rest of the process: Core Audio only. WASAPI shared mode asks for its own period with every
/// stream, and an ASIO driver's default is its preferred size, which cpal reads every time it
/// creates the buffers, so `BufferSize::Default` already opens at the device default there.
fn keeps_buffer_size(host: &str) -> bool {
    host == "CoreAudio"
}

/// [`remember_default`] on a host that keeps a buffer size ([`keeps_buffer_size`]); `None`, with
/// no probe, on any other host.
fn remember_for_host(host: &str, known: &DefaultBuffers, key: &str, want: cpal::BufferSize, probe: impl FnOnce() -> Option<u32>) -> Option<u32> {
    if !keeps_buffer_size(host) {
        return None;
    }
    remember_default(known, key, want, probe)
}

/// The default buffer remembered for `key`. Before a fixed size is first set, `probe` reads the
/// size the device runs at, and that is remembered. A probe that cannot read it is not repeated:
/// the fixed size is set on the device anyway, so a later probe would read that size instead.
///
/// The lock is held only to look the device up and to store the result, never while `probe` runs.
/// While it runs the device is marked as being probed: an open of that device at a fixed size
/// meanwhile gets `None` and marks the probe as raced, since it may read that size; its result is
/// then dropped and `None` is remembered.
fn remember_default(known: &DefaultBuffers, key: &str, want: cpal::BufferSize, probe: impl FnOnce() -> Option<u32>) -> Option<u32> {
    let fixed = matches!(want, cpal::BufferSize::Fixed(_));
    {
        let mut entries = lock_known(known);
        if let Some((_, state)) = entries.iter_mut().find(|(k, _)| k == key) {
            return match state {
                Remembered::Known(n) => *n,
                Remembered::Probing { raced } => {
                    *raced |= fixed;
                    None
                }
            };
        }
        if !fixed {
            return None;
        }
        entries.push((key.to_string(), Remembered::Probing { raced: false }));
    }
    let n = probe();
    let mut entries = lock_known(known);
    let (_, state) = entries.iter_mut().find(|(k, _)| k == key)?;
    let n = if *state == (Remembered::Probing { raced: false }) { n } else { None };
    *state = Remembered::Known(n);
    n
}

/// The buffer sizes to open a stream with, in order: the chosen fixed size, then the device
/// default by size when SoundCraft has to ask for it so (`default`, from [`default_buffer`]),
/// then cpal's default.
pub(crate) fn buffer_attempts(want: cpal::BufferSize, default: Option<u32>) -> Vec<cpal::BufferSize> {
    let fixed = matches!(want, cpal::BufferSize::Fixed(_)).then_some(want);
    let mut attempts: Vec<cpal::BufferSize> = Vec::new();
    for b in fixed.into_iter().chain(default.map(cpal::BufferSize::Fixed)).chain([cpal::BufferSize::Default]) {
        if !attempts.contains(&b) {
            attempts.push(b);
        }
    }
    attempts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trips_and_tolerates_missing_fields() {
        let c = AudioConfig {
            system: Some("WASAPI".into()),
            output: Some("Speakers".into()),
            input: None,
            sample_rate: Some(48_000),
            buffer_size: Some(256),
        };
        let s = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<AudioConfig>(&s).unwrap(), c);
        assert_eq!(serde_json::from_str::<AudioConfig>("{}").unwrap(), AudioConfig::default());
        assert_eq!(serde_json::from_str::<AudioConfig>(r#"{"output":"X","unknown":1}"#).unwrap().output.as_deref(), Some("X"));
    }

    /// Build a cpal configuration range for tests with a 64..1024-frame buffer.
    fn range(channels: u16, min: u32, max: u32, format: cpal::SampleFormat) -> cpal::SupportedStreamConfigRange {
        cpal::SupportedStreamConfigRange::new(channels, min, max, cpal::SupportedBufferSize::Range { min: 64, max: 1024 }, format)
    }

    /// When the default sample format has no usable conversion, the same rate opens with a supported format; the
    /// nearest channel count keeps the device open, and unsupported rates fail.
    #[test]
    fn a_default_format_the_streams_cannot_convert_uses_a_supported_one_at_the_same_rate() {
        let configs = [
            range(2, 44_100, 48_000, cpal::SampleFormat::I24),
            range(2, 44_100, 48_000, cpal::SampleFormat::I16),
            range(2, 44_100, 48_000, cpal::SampleFormat::F32),
            range(2, 96_000, 96_000, cpal::SampleFormat::F32),
        ];
        let c = supported_format_config(&configs, 48_000, 2).unwrap();
        assert_eq!((c.sample_rate(), c.channels(), c.sample_format()), (48_000, 2, cpal::SampleFormat::F32));
        assert_eq!(supported_format_config(&configs, 96_000, 2).map(|c| c.sample_format()), Some(cpal::SampleFormat::F32));
        assert_eq!(
            supported_format_config(&configs, 48_000, 1).map(|c| (c.channels(), c.sample_format())),
            Some((2, cpal::SampleFormat::F32)),
            "with no mono stream, the nearest usable channel count keeps the device open"
        );
        let i24_only = [range(2, 44_100, 48_000, cpal::SampleFormat::I24)];
        assert!(supported_format_config(&i24_only, 48_000, 2).is_none(), "no supported format at this rate");
    }

    /// cpal 0.18 may name an I24 stereo default while the only format the callbacks decode is a
    /// wider F32 stream at another supported rate. The default-rate search finds nothing usable,
    /// so the output fallback retries at the session rate over any usable channel count; the mix
    /// already folds or copies channels and resamples.
    #[test]
    fn a_default_format_with_no_usable_same_rate_stream_falls_back_to_the_session_rate() {
        let configs = [range(2, 44_100, 44_100, cpal::SampleFormat::I24), range(8, 48_000, 48_000, cpal::SampleFormat::F32)];
        assert!(supported_format_config(&configs, 44_100, 2).is_none(), "the default rate has no usable format");
        let c = supported_format_config(&configs, 48_000, 2).expect("the wider F32 stream at the session rate");
        assert_eq!((c.sample_rate(), c.channels(), c.sample_format()), (48_000, 8, cpal::SampleFormat::F32));
    }

    /// Only device-not-available and invalidated-stream errors stop playback; other cpal errors are treated as
    /// recoverable.
    #[test]
    fn only_a_dead_stream_is_reported() {
        let error = |kind| cpal::Error::with_message(kind, "test");
        assert!(stream_lost(&error(cpal::ErrorKind::DeviceNotAvailable)));
        assert!(stream_lost(&error(cpal::ErrorKind::StreamInvalidated)), "the stream must be rebuilt");
        for kind in [
            cpal::ErrorKind::DeviceChanged,
            cpal::ErrorKind::DeviceBusy,
            cpal::ErrorKind::HostUnavailable,
            cpal::ErrorKind::Xrun,
            cpal::ErrorKind::BackendError,
        ] {
            assert!(!stream_lost(&error(kind)), "{kind:?} must not stop the stream");
        }
    }

    #[test]
    fn buffer_sizes_follow_the_device_range() {
        let r = cpal::SupportedBufferSize::Range { min: 64, max: 1024 };
        assert_eq!(buffer_size(Some(256), &r), cpal::BufferSize::Fixed(256));
        assert_eq!(buffer_size(Some(32), &r), cpal::BufferSize::Default);
        assert_eq!(buffer_size(Some(4096), &r), cpal::BufferSize::Default);
        assert_eq!(buffer_size(None, &r), cpal::BufferSize::Default);
        assert_eq!(buffer_size(Some(128), &cpal::SupportedBufferSize::Unknown), cpal::BufferSize::Fixed(128));
        assert_eq!(buffer_size(Some(1 << 20), &cpal::SupportedBufferSize::Unknown), cpal::BufferSize::Default);
        let d = DeviceInfo {
            name: "x".into(),
            is_default: true,
            max_channels: 2,
            sample_rates: vec![48_000],
            buffer_min: Some(64),
            buffer_max: Some(1024),
        };
        assert_eq!(d.buffer_sizes(), [64, 128, 256, 512, 1024]);
        let open = DeviceInfo { buffer_min: None, buffer_max: None, ..d };
        assert_eq!(open.buffer_sizes().len(), STANDARD_BUFFERS.len());
    }

    #[test]
    fn the_default_buffer_is_read_before_the_first_fixed_size_and_kept() {
        let known = DefaultBuffers::new(Vec::new());
        let fixed = cpal::BufferSize::Fixed(64);
        // The default alone needs no probe: cpal's default is still the device's.
        let mut probes = 0;
        assert_eq!(
            remember_default(&known, "a", cpal::BufferSize::Default, || {
                probes += 1;
                Some(64)
            }),
            None
        );
        assert_eq!(probes, 0);
        // The first fixed size reads the size the device runs at, once.
        assert_eq!(remember_default(&known, "a", fixed, || Some(512)), Some(512));
        assert_eq!(remember_default(&known, "a", fixed, || Some(64)), Some(512));
        // The default after a fixed size goes back to the size read before it.
        assert_eq!(remember_default(&known, "a", cpal::BufferSize::Default, || Some(64)), Some(512));
        // Another device has its own.
        assert_eq!(remember_default(&known, "b", fixed, || Some(256)), Some(256));
        // A probe that cannot read it is not repeated after the fixed size was set: a later probe
        // would read that fixed size and restore it as the default.
        assert_eq!(remember_default(&known, "c", fixed, || None), None);
        let mut probes = 0;
        let mut later = || {
            probes += 1;
            Some(64)
        };
        assert_eq!(remember_default(&known, "c", cpal::BufferSize::Fixed(128), &mut later), None);
        assert_eq!(remember_default(&known, "c", cpal::BufferSize::Default, &mut later), None);
        assert_eq!(probes, 0);
    }

    /// Only Core Audio keeps a buffer size for the whole process: other hosts are never probed and
    /// never asked for a size by number, whatever the sequence (host as a value, as in #1749).
    #[test]
    fn only_core_audio_remembers_a_default_buffer() {
        use cpal::BufferSize::{Default, Fixed};
        for (host, expect) in [("CoreAudio", Some(512)), ("WASAPI", None), ("ASIO", None), ("ALSA", None), ("JACK", None)] {
            let known = DefaultBuffers::new(Vec::new());
            let mut probes = 0;
            let mut got = None;
            for want in [Default, Fixed(64), Default] {
                got = remember_for_host(host, &known, "dev", want, || {
                    probes += 1;
                    Some(512)
                });
            }
            assert_eq!(got, expect, "{host}");
            assert_eq!(probes, usize::from(expect.is_some()), "{host}");
        }
    }

    /// A probe that never returns must not stop opens of other devices: the lock is free while it
    /// runs.
    #[test]
    fn a_held_probe_does_not_block_another_device() {
        use std::sync::mpsc::channel;
        let known = std::sync::Arc::new(DefaultBuffers::new(Vec::new()));
        let fixed = cpal::BufferSize::Fixed(64);
        let (started_tx, started_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let held = {
            let known = known.clone();
            std::thread::spawn(move || {
                remember_for_host("CoreAudio", &known, "a", fixed, || {
                    started_tx.send(()).unwrap();
                    release_rx.recv().ok();
                    Some(512)
                })
            })
        };
        started_rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the probe started");
        // Another device, and the same device at the default, return while the probe is held.
        let other = {
            let known = known.clone();
            std::thread::spawn(move || {
                let b = remember_for_host("CoreAudio", &known, "b", fixed, || Some(256));
                let a = remember_for_host("CoreAudio", &known, "a", cpal::BufferSize::Default, || Some(1));
                (b, a)
            })
        };
        // Wait for it with a limit, so a regression fails instead of hanging.
        let mut waited = 0;
        while !other.is_finished() && waited < 200 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            waited += 1;
        }
        let finished = other.is_finished();
        release_tx.send(()).unwrap();
        assert!(finished, "an open of another device waited for the held probe");
        assert_eq!(other.join().unwrap(), (Some(256), None));
        assert_eq!(held.join().unwrap(), Some(512), "nothing else opened device a at a fixed size");
        assert_eq!(remember_default(&known, "a", cpal::BufferSize::Default, || None), Some(512));
    }

    /// A fixed-size open of the same device while its first probe runs may have set that size
    /// before the probe read it: the late result is not trusted.
    #[test]
    fn a_probe_that_raced_a_fixed_open_remembers_no_size() {
        let known = DefaultBuffers::new(Vec::new());
        let fixed = cpal::BufferSize::Fixed(64);
        let got = remember_default(&known, "a", fixed, || {
            // Another open of the same device, at another fixed size, goes ahead.
            assert_eq!(remember_default(&known, "a", cpal::BufferSize::Fixed(128), || Some(1)), None);
            Some(128)
        });
        assert_eq!(got, None);
        assert_eq!(remember_default(&known, "a", cpal::BufferSize::Default, || Some(1)), None);
        // An open at the default meanwhile sets no size, so the probe stays good.
        let got = remember_default(&known, "b", fixed, || {
            assert_eq!(remember_default(&known, "b", cpal::BufferSize::Default, || Some(1)), None);
            Some(512)
        });
        assert_eq!(got, Some(512));
        assert_eq!(remember_default(&known, "b", cpal::BufferSize::Default, || None), Some(512));
    }

    /// A probe that never returns leaves the caller, not only other devices, free: the open goes on
    /// with no size remembered, and the late answer is not used.
    #[test]
    fn a_probe_that_does_not_answer_does_not_hold_the_caller() {
        use std::sync::mpsc::channel;
        let limit = std::time::Duration::from_millis(100);
        let (release_tx, release_rx) = channel::<()>();
        let known = DefaultBuffers::new(Vec::new());
        let fixed = cpal::BufferSize::Fixed(64);
        let held = within(limit, move || {
            release_rx.recv().ok();
            Some(512)
        });
        let started = std::time::Instant::now();
        assert_eq!(remember_for_host("CoreAudio", &known, "a", fixed, held), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "the caller waited for the probe");
        release_tx.send(()).ok();
        // The late answer is not remembered, and the probe is not run again.
        let mut probes = 0;
        assert_eq!(
            remember_for_host("CoreAudio", &known, "a", cpal::BufferSize::Default, || {
                probes += 1;
                Some(1)
            }),
            None
        );
        assert_eq!(probes, 0);
        // A probe that answers in time, and one that panics.
        assert_eq!(within(std::time::Duration::from_secs(10), || Some(256))(), Some(256));
        assert_eq!(within(std::time::Duration::from_secs(10), || -> Option<u32> { panic!("probe") })(), None);
    }

    #[test]
    fn the_device_default_is_asked_for_by_size_when_it_is_known() {
        use cpal::BufferSize::{Default, Fixed};
        assert_eq!(buffer_attempts(Fixed(64), None), [Fixed(64), Default]);
        assert_eq!(buffer_attempts(Default, None), [Default]);
        assert_eq!(buffer_attempts(Fixed(64), Some(512)), [Fixed(64), Fixed(512), Default]);
        assert_eq!(buffer_attempts(Default, Some(512)), [Fixed(512), Default]);
        assert_eq!(buffer_attempts(Fixed(512), Some(512)), [Fixed(512), Default]);
    }

    #[test]
    fn unknown_systems_and_devices_fall_back_to_the_defaults() {
        let cfg = AudioConfig { system: Some("No Such System".into()), ..Default::default() };
        assert_eq!(host(&cfg).id(), cpal::default_host().id());
        // No device with this name exists: the default (or none, on a machine without audio).
        let h = cpal::default_host();
        let fallback = device(&h, Some("No Such Device 1234"), true).as_ref().and_then(device_name);
        assert_eq!(fallback, h.default_output_device().as_ref().and_then(device_name));
    }

    #[test]
    fn enumeration_does_not_fail() {
        let systems = audio_systems();
        // Every listed system has a name; on a machine without audio the lists are just empty.
        assert!(systems.iter().all(|s| !s.name.is_empty()));
        assert!(systems.iter().filter(|s| s.is_default).count() <= 1);
    }
}
