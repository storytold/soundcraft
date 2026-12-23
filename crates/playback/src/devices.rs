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

/// The output (or input) device named `name`, when there is one by that name.
pub(crate) fn chosen_device(host: &cpal::Host, name: Option<&str>, output: bool) -> Option<cpal::Device> {
    let want = name?;
    if output { host.output_devices().ok() } else { host.input_devices().ok() }
        .and_then(|mut ds| ds.find(|d| device_name(d).as_deref() == Some(want)))
}

/// The default output (or input) device, saying so when the named device `name` was not found.
pub(crate) fn default_device(host: &cpal::Host, name: Option<&str>, output: bool) -> Option<cpal::Device> {
    if let Some(want) = name {
        log::warn!("audio device `{want}` is not available; using the default");
    }
    if output { host.default_output_device() } else { host.default_input_device() }
}

/// At most this many fallback devices are tried, so a machine where nothing opens still starts
/// promptly (each failed ALSA open can take a moment).
const MAX_FALLBACKS: usize = 8;

/// Where an ALSA device stands as a fallback for a system default that would not open (lower is
/// tried first), from its PCM name and its description; `None` for one that is never tried.
///
/// The sound servers come first: they share the card with other programs and are what `default`
/// normally routes to, so PipeWire still plays when `default` goes to a PulseAudio server that
/// is not running. PipeWire is tried before PulseAudio whatever order ALSA lists them in: where
/// both exist, `pulse` usually goes through PipeWire anyway, and in #540 it was PulseAudio that
/// refused. Then each card's own default (`sysdefault:`), which goes through the card's
/// ALSA configuration (usually software mixing on its main output), cards whose name says HDMI or
/// DisplayPort last, since a monitor often has no speakers. Nothing else is tried: `null`
/// discards everything, `default` already failed, raw `hw:`/`plughw:` devices take the card from
/// every other program, a card's many per-device outputs would crowd out the other cards, and
/// cpal notes that a plugin device that fails to open can leak descriptors and leave every later
/// ALSA open failing. `jack` is left out too: opening it can start a JACK server.
pub(crate) fn fallback_rank(pcm: &str, description: &str) -> Option<u8> {
    let display = is_display(description);
    match pcm.split_once(':') {
        None if pcm == "pipewire" => Some(0),
        None if pcm == "pulse" => Some(1),
        Some(("sysdefault", card)) if !card.is_empty() => Some(if display { 3 } else { 2 }),
        _ => None,
    }
}

/// True for a card whose name says it drives a monitor (HDMI, DisplayPort): often no speakers,
/// and never a microphone.
pub(crate) fn is_display(description: &str) -> bool {
    let description = description.to_ascii_lowercase();
    ["hdmi", "displayport"].iter().any(|word| description.contains(word))
}

/// The devices worth trying, in [`fallback_rank`] order, from `(item, PCM name, description)`;
/// skips `tried` (the device that already failed) and keeps at most [`MAX_FALLBACKS`]. The order
/// among equal ranks is the host's.
pub(crate) fn order_fallbacks<T>(devices: impl IntoIterator<Item = (T, String, String)>, tried: Option<&str>) -> Vec<T> {
    let mut ranked: Vec<(u8, T)> = devices
        .into_iter()
        .filter(|(_, pcm, _)| Some(pcm.as_str()) != tried)
        .filter_map(|(item, pcm, description)| fallback_rank(&pcm, &description).map(|rank| (rank, item)))
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().take(MAX_FALLBACKS).map(|(_, item)| item).collect()
}

/// Other devices to try when `default` (the system default output, or input when `output` is
/// false) will not open. Only ALSA has them: there `default` is a route through a sound server or
/// plugin that can fail on its own while the card and the other routes still work (#540). Other
/// systems' defaults are the devices themselves, so elsewhere this is empty. Never used for a
/// device the user chose: that one either works or the app says it does not, rather than sound
/// playing or recording somewhere else.
pub(crate) fn fallback_devices(host: &cpal::Host, default: Option<&cpal::Device>, output: bool) -> Vec<cpal::Device> {
    if host.id().name() != "ALSA" {
        return Vec::new();
    }
    // On ALSA a device's id is its PCM name (`default`, `pipewire`, `sysdefault:CARD=…`).
    let pcm = |d: &cpal::Device| d.id().ok().map(|id| id.id().to_owned());
    let description = |d: &cpal::Device| d.description().ok().map(|desc| desc.name().to_owned()).unwrap_or_default();
    let tried = default.and_then(pcm);
    let Ok(devices) = (if output { host.output_devices() } else { host.input_devices() }) else { return Vec::new() };
    order_fallbacks(
        devices.filter_map(|d| {
            let name = pcm(&d)?;
            let desc = description(&d);
            // A monitor's card has no microphone: opening it as an input only wastes a try.
            (output || !is_display(&desc)).then_some((d, name, desc))
        }),
        tried.as_deref(),
    )
}

/// The candidates in the order to try them, and whether the first is the system default. A
/// `chosen` device is the only candidate (the default and the fallbacks are never looked up).
/// Otherwise the default comes first, then the fallbacks, which are listed only once the caller
/// gets past the default, so a working default costs no extra enumeration.
pub(crate) fn lazy_candidates<D: Clone>(
    chosen: Option<D>,
    default: impl FnOnce() -> Option<D>,
    fallbacks: impl FnOnce(Option<&D>) -> Vec<D>,
) -> (impl Iterator<Item = D>, bool) {
    let is_default = chosen.is_none();
    let first = if is_default { default() } else { chosen };
    let tried = first.clone();
    let rest = std::iter::once_with(move || if is_default { fallbacks(tried.as_ref()) } else { Vec::new() }).flatten();
    (first.into_iter().chain(rest), is_default)
}

/// The device name `cfg` chooses for output, or for input when `output` is false.
pub(crate) fn choice(cfg: &AudioConfig, output: bool) -> Option<&str> {
    if output { cfg.output.as_deref() } else { cfg.input.as_deref() }
}

/// The output (or input) devices to try for `cfg`, in order, and whether the first is the system
/// default: the device `cfg` names when the host has it, else the default then, on ALSA, the
/// fallbacks [`fallback_devices`] picks.
pub(crate) fn candidates(cfg: &AudioConfig, output: bool) -> (impl Iterator<Item = cpal::Device>, bool) {
    let host = host(cfg);
    let name = choice(cfg, output);
    let chosen = chosen_device(&host, name, output);
    let default = if chosen.is_none() { default_device(&host, name, output) } else { None };
    lazy_candidates(chosen, move || default, move |tried| fallback_devices(&host, tried, output))
}

/// Why the device does not run at the chosen buffer size, when it does not. `running` is the
/// size the open stream reports it runs at, when it reports one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferNote {
    /// The size is outside the range the driver reports; the device runs at its default buffer.
    /// A range of one size (a shared-mode WASAPI device reports only its period) means the device
    /// runs only at that size.
    OutsideRange { min: u32, max: u32, running: Option<u32> },
    /// The driver refused the size although it reports no range, or one that holds the size; the
    /// device runs at its default buffer.
    Refused { want: u32, running: Option<u32> },
    /// The device took the size, but the open stream runs at another one (a host may round a
    /// fixed size to one the hardware supports).
    Rounded { want: u32, running: u32 },
}

impl BufferNote {
    /// The note in English (the reply's `buffer_note`, and the key of the window's translation).
    pub fn english(&self) -> String {
        match *self {
            BufferNote::OutsideRange { min, max, .. } if min == max => format!("The device runs only at {min} samples."),
            BufferNote::OutsideRange { min, max, running: Some(n) } => {
                format!("The device allows {min}–{max} samples; it runs at its default buffer, {n} samples.")
            }
            BufferNote::OutsideRange { min, max, running: None } => format!("The device allows {min}–{max} samples; it runs at its default buffer."),
            BufferNote::Refused { want, running: Some(n) } => {
                format!("The device did not take {want} samples; it runs at its default buffer, {n} samples.")
            }
            BufferNote::Refused { want, running: None } => format!("The device did not take {want} samples; it runs at its default buffer."),
            BufferNote::Rounded { want, running } => format!("The device runs at {running} samples, not {want}."),
        }
    }
}

/// The note for a chosen buffer (`want`) the device did not take (`used`, `None` for its
/// default), or took but runs at another size, given the range its driver reports and the size
/// the open stream runs at.
pub fn buffer_note(want: Option<u32>, used: Option<u32>, range: Option<(u32, u32)>, running: Option<u32>) -> Option<BufferNote> {
    let want = want?;
    if used == Some(want) {
        return running.filter(|&n| n != want).map(|running| BufferNote::Rounded { want, running });
    }
    Some(match range {
        Some((min, max)) if !(min..=max).contains(&want) => BufferNote::OutsideRange { min, max, running },
        _ => BufferNote::Refused { want, running },
    })
}

/// The range a driver reports, if it reports one.
pub(crate) fn buffer_range(supported: &cpal::SupportedBufferSize) -> Option<(u32, u32)> {
    match supported {
        cpal::SupportedBufferSize::Range { min, max } => Some((*min, *max)),
        cpal::SupportedBufferSize::Unknown => None,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A buffer the driver does not take is said, not silently replaced (#1757).
    #[test]
    fn a_buffer_the_device_did_not_take_gets_a_note() {
        // The RME UFX on Core Audio allows 15..=3072 frames (measured); 4096 opens at its default.
        assert_eq!(buffer_note(Some(4096), None, Some((15, 3072)), None), Some(BufferNote::OutsideRange { min: 15, max: 3072, running: None }));
        assert_eq!(
            BufferNote::OutsideRange { min: 15, max: 3072, running: None }.english(),
            "The device allows 15–3072 samples; it runs at its default buffer."
        );
        // The driver gave no range and refused the size.
        assert_eq!(buffer_note(Some(100), None, None, None), Some(BufferNote::Refused { want: 100, running: None }));
        // A size within the reported range that still failed is refused, not outside the range.
        assert_eq!(buffer_note(Some(256), None, Some((15, 3072)), None), Some(BufferNote::Refused { want: 256, running: None }));
        // Taken as asked, or nothing asked: no note.
        assert_eq!(buffer_note(Some(256), Some(256), Some((15, 3072)), Some(256)), None);
        assert_eq!(buffer_note(None, None, Some((15, 3072)), Some(512)), None);
    }

    /// The note says the size the device runs at, when the stream reports it.
    #[test]
    fn the_note_says_the_buffer_the_device_runs_at() {
        let note = buffer_note(Some(4096), None, Some((15, 3072)), Some(512)).unwrap();
        assert_eq!(note, BufferNote::OutsideRange { min: 15, max: 3072, running: Some(512) });
        assert_eq!(note.english(), "The device allows 15–3072 samples; it runs at its default buffer, 512 samples.");
        let refused = buffer_note(Some(100), None, None, Some(480)).unwrap();
        assert_eq!(refused.english(), "The device did not take 100 samples; it runs at its default buffer, 480 samples.");
    }

    /// A fixed size the device opened with can still run at another size (cpal: "the host may
    /// round to hardware-supported values"); the note names the size it runs at.
    #[test]
    fn a_size_the_device_took_but_runs_differently_gets_a_note() {
        let note = buffer_note(Some(100), Some(100), Some((15, 3072)), Some(128)).unwrap();
        assert_eq!(note, BufferNote::Rounded { want: 100, running: 128 });
        assert_eq!(note.english(), "The device runs at 128 samples, not 100.");
        assert_eq!(buffer_note(Some(100), Some(100), Some((15, 3072)), Some(100)), None, "runs as asked");
        assert_eq!(buffer_note(Some(100), Some(100), Some((15, 3072)), None), None, "no running size reported");
    }

    /// A shared-mode WASAPI device reports one size (its period, 480 frames at 48 kHz on the
    /// Windows test machine), so the range has a single value.
    #[test]
    fn a_device_with_one_buffer_size_is_said_to_run_only_at_it() {
        let note = buffer_note(Some(256), None, Some((480, 480)), Some(480)).unwrap();
        assert_eq!(note, BufferNote::OutsideRange { min: 480, max: 480, running: Some(480) });
        assert_eq!(note.english(), "The device runs only at 480 samples.");
        assert_eq!(buffer_note(Some(256), None, Some((480, 480)), None).unwrap().english(), "The device runs only at 480 samples.");
    }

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
    fn unknown_systems_and_devices_fall_back_to_the_defaults() {
        let cfg = AudioConfig { system: Some("No Such System".into()), ..Default::default() };
        assert_eq!(host(&cfg).id(), cpal::default_host().id());
        // No device with this name exists: the default (or none, on a machine without audio).
        let h = cpal::default_host();
        assert!(chosen_device(&h, Some("No Such Device 1234"), true).is_none());
        let fallback = default_device(&h, Some("No Such Device 1234"), true).as_ref().and_then(device_name);
        assert_eq!(fallback, h.default_output_device().as_ref().and_then(device_name));
    }

    /// #540: when ALSA's `default` will not open (it routes to a PulseAudio server that is not
    /// running), the sound servers are tried first, then each card's own default, a card named
    /// HDMI last; `default` itself, `null`, `jack`, plugin and per-device hardware outputs never.
    #[test]
    fn a_failed_default_falls_back_to_a_sound_server_then_a_card() {
        // As cpal 0.18 lists ALSA outputs: the PCM hints, then `hw:` and `plughw:` per card device
        // by card index (the same devices the hints already name by card id).
        let listed = [
            ("null", "Discard all samples (playback) or generate zero samples (capture)"),
            ("pipewire", "PipeWire Sound Server"),
            ("default", "Default ALSA Output (currently PipeWire Media Server)"),
            ("jack", "JACK Audio Connection Kit"),
            ("lavrate", "Rate Converter Plugin Using Libav/FFmpeg Library"),
            ("sysdefault:CARD=NVidia", "HDA NVidia, HDMI 0"),
            ("hdmi:CARD=NVidia,DEV=0", "HDA NVidia, HDMI 0"),
            ("sysdefault:CARD=PCH", "HDA Intel PCH, ALC3246 Analog"),
            ("front:CARD=PCH,DEV=0", "HDA Intel PCH, ALC3246 Analog"),
            ("dmix:CARD=PCH,DEV=0", "HDA Intel PCH, ALC3246 Analog"),
            ("pulse", "PulseAudio Sound Server"),
            ("hw:CARD=PCH,DEV=0", "HDA Intel PCH, ALC3246 Analog"),
            ("plughw:CARD=PCH,DEV=0", "HDA Intel PCH, ALC3246 Analog"),
            ("hw:CARD=0,DEV=0", "HDA Intel PCH, ALC3246 Analog"),
            ("plughw:CARD=0,DEV=0", "HDA Intel PCH, ALC3246 Analog"),
        ];
        let list = || listed.iter().map(|(pcm, desc)| (*pcm, (*pcm).to_owned(), (*desc).to_owned()));
        assert_eq!(order_fallbacks(list(), Some("default")), ["pipewire", "pulse", "sysdefault:CARD=PCH", "sysdefault:CARD=NVidia"]);
        // The output that already failed is not tried again.
        assert!(!order_fallbacks(list(), Some("pipewire")).contains(&"pipewire"));
        // PipeWire comes before PulseAudio even when ALSA lists `pulse` first.
        let reversed = || listed.iter().rev().map(|(pcm, desc)| (*pcm, (*pcm).to_owned(), (*desc).to_owned()));
        assert_eq!(order_fallbacks(reversed(), Some("default")), ["pipewire", "pulse", "sysdefault:CARD=PCH", "sysdefault:CARD=NVidia"]);
    }

    #[test]
    fn fallbacks_are_capped_and_never_include_unsafe_names() {
        let many = (0..20).map(|i| (i, format!("sysdefault:CARD={i}"), String::new()));
        assert_eq!(order_fallbacks(many, None).len(), MAX_FALLBACKS);
        for name in ["null", "default", "jack", "pipewire:x", "sysdefault", "sysdefault:", "hw:CARD=0,DEV=0", "plughw:CARD=0,DEV=0", "oss", ""] {
            assert_eq!(fallback_rank(name, ""), None, "{name:?} must not be tried");
        }
        assert!(fallback_rank("sysdefault:CARD=A", "Card, DisplayPort 1") > fallback_rank("sysdefault:CARD=B", "Card, Analog"));
    }

    /// A device the user chose is the only candidate: the default and the fallbacks are never
    /// looked up, so a chosen device that fails leaves the player silent rather than playing (or
    /// recording) somewhere else.
    #[test]
    fn a_chosen_device_gets_no_fallback() {
        let (looked_default, looked_fallbacks) = (std::cell::Cell::new(false), std::cell::Cell::new(false));
        let (list, is_default) = lazy_candidates(
            Some("USB interface"),
            || {
                looked_default.set(true);
                Some("default")
            },
            |_| {
                looked_fallbacks.set(true);
                vec!["pipewire"]
            },
        );
        assert!(!is_default);
        assert_eq!(list.collect::<Vec<_>>(), ["USB interface"]);
        assert!(!looked_default.get() && !looked_fallbacks.get());
    }

    /// Without a chosen device: the default first, then the fallbacks, which are only listed when
    /// the caller gets past the default, and are told which device already failed.
    #[test]
    fn the_default_comes_first_and_the_fallbacks_are_listed_lazily() {
        let looked = std::cell::Cell::new(false);
        let (mut list, is_default) = lazy_candidates(
            None,
            || Some("default"),
            |tried: Option<&&str>| {
                looked.set(true);
                assert_eq!(tried, Some(&"default"));
                vec!["pipewire", "sysdefault:CARD=PCH"]
            },
        );
        assert!(is_default);
        assert_eq!(list.next(), Some("default"));
        assert!(!looked.get(), "the fallbacks are listed only after the default");
        assert_eq!(list.collect::<Vec<_>>(), ["pipewire", "sysdefault:CARD=PCH"]);
        // No device at all: only the fallbacks.
        let (list, _) = lazy_candidates(
            None,
            || None,
            |tried: Option<&&str>| {
                assert_eq!(tried, None);
                vec!["pipewire"]
            },
        );
        assert_eq!(list.collect::<Vec<_>>(), ["pipewire"]);
    }

    #[test]
    fn enumeration_does_not_fail() {
        let systems = audio_systems();
        // Every listed system has a name; on a machine without audio the lists are just empty.
        assert!(systems.iter().all(|s| !s.name.is_empty()));
        assert!(systems.iter().filter(|s| s.is_default).count() <= 1);
    }
}
