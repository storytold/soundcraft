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
    /// The audio system's id for it (empty when the system gives none).
    pub id: String,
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

/// A device as its audio system knows it: its name, which other devices may have too, and its id
/// (empty when the system gives none).
#[derive(Clone)]
struct Ident {
    name: String,
    id: String,
}

/// The audio system's id for `d` (empty when the system gives none).
pub(crate) fn device_id(d: &cpal::Device) -> String {
    d.id().map(|id| id.id().to_owned()).unwrap_or_default()
}

/// The name and id of `d`, or `None` when it has no readable name.
fn ident(d: &cpal::Device) -> Option<Ident> {
    Some(Ident { name: device_name(d)?, id: device_id(d) })
}

/// What is added to the name of a device when another one has that name too.
fn added(id: &str) -> String {
    format!(" ({id})")
}

/// Whether `saved` is the device of this id, listed as `name` or so called, saved with its id
/// added. It does not depend on the other devices, which may be gone by now.
fn saved_with_id(saved: &str, name: &str, id: &str) -> bool {
    let added = added(id);
    !id.is_empty() && saved.ends_with(&added) && saved.trim_end_matches(&added) == name.trim_end_matches(&added)
}

/// The names `devices` are shown, chosen and saved under, so that each means one device. cpal's
/// own names do not: ALSA gives the devices of one card the same name, and "Default Audio Device"
/// is both its default (which a sound server may provide) and `sysdefault` (the first card itself,
/// past the sound server). The first device of a name keeps it, so a saved choice still opens the
/// device it did; the others get their id added, again if that is a device's own name.
/// `own_default` is the default when it is not one of the devices ([`own_default`]): its name is
/// kept for it.
fn list_names(own_default: Option<&Ident>, devices: &[Ident]) -> Vec<String> {
    let own_names = || own_default.into_iter().chain(devices);
    let before = |i: usize| own_default.into_iter().chain(devices.iter().take(i));
    let name = |(i, d): (usize, &Ident)| {
        let mut name = d.name.clone();
        if !d.id.is_empty() && before(i).any(|other| other.name == d.name && other.id != d.id) {
            while own_names().any(|other| other.name == name) {
                name.push_str(&added(&d.id));
            }
        }
        name
    };
    devices.iter().enumerate().map(name).collect()
}

/// The device of `list` that `saved` means: the first of that name, else the one saved with its
/// id added ([`list_names`]). Goes through the list once and stops at the name, as going on is
/// not free: ASIO loads each driver.
fn find_saved<D>(saved: &str, list: impl Iterator<Item = D>, ident: impl Fn(&D) -> Option<Ident>) -> Option<D> {
    let mut with_id = None;
    for device in list {
        let Some(Ident { name, id }) = ident(&device) else { continue };
        if name == saved {
            return Some(device);
        }
        if with_id.is_none() && saved_with_id(saved, &name, &id) {
            with_id = Some(device);
        }
    }
    with_id
}

/// The one of the listed `devices` that opens for the saved choice `saved` ([`find_saved`]).
pub fn saved_device<'a>(devices: &'a [DeviceInfo], saved: &str) -> Option<&'a DeviceInfo> {
    devices.iter().find(|d| d.name == saved).or_else(|| devices.iter().find(|d| saved_with_id(saved, &d.name, &d.id)))
}

/// The name to show for the open device of this name and id: the saved choice, with its id, only if
/// that is the device it means. A default of the same name that opened instead shows its own name.
pub fn open_name<'a>(name: &'a str, id: &str, saved: Option<&'a str>) -> &'a str {
    saved.filter(|saved| saved_with_id(saved, name, id)).unwrap_or(name)
}

/// The default output (or input) device of `host`.
fn default_device(host: &cpal::Host, output: bool) -> Option<cpal::Device> {
    if output { host.default_output_device() } else { host.default_input_device() }
}

/// The default device of `host` where it is a device of its own: ALSA's `default`, which the list
/// may show under another name or not at all. On the other systems it is one of the listed devices
/// (and asking for it is not free: ASIO loads a driver).
fn own_default(host: &cpal::Host, output: bool) -> Option<cpal::Device> {
    if host.id().name() == "ALSA" { default_device(host, output) } else { None }
}

/// Describe one cpal device as [`DeviceInfo`], or return `None` when its supported configurations cannot be
/// read. Only formats the playback path can convert are considered.
fn describe(d: &cpal::Device, ident: &Ident, is_default: bool, output: bool) -> Option<DeviceInfo> {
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
    let Ident { name, id } = ident.clone();
    Some(DeviceInfo { is_default, name, id, max_channels, sample_rates, buffer_min, buffer_max })
}

/// The output (or input) devices of `host` as the settings window lists them.
fn listed(host: &cpal::Host, output: bool) -> Vec<DeviceInfo> {
    let default = default_device(host, output);
    let default_id = default.as_ref().and_then(|d| d.id().ok());
    let default_name = default.as_ref().and_then(device_name);
    let own = own_default(host, output);
    let devices = if output { host.output_devices().ok() } else { host.input_devices().ok() };
    // One at a time: ASIO holds one driver. A device that cannot be described still has its name.
    let (idents, described): (Vec<Ident>, Vec<Option<DeviceInfo>>) = devices
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let is_default = match (&default_id, d.id().ok()) {
                (Some(default), Some(id)) => *default == id,
                _ => default_name.is_some() && default_name == device_name(&d),
            };
            let ident = ident(&d)?;
            let info = describe(&d, &ident, is_default, output);
            Some((ident, info))
        })
        .unzip();
    let names = list_names(own.as_ref().and_then(ident).as_ref(), &idents);
    let mut infos: Vec<DeviceInfo> = described.into_iter().zip(names).filter_map(|(info, name)| Some(DeviceInfo { name, ..info? })).collect();
    // The settings window reads the default's rates and buffers from its entry.
    if !infos.iter().any(|d| d.is_default)
        && let Some(info) = own.and_then(|d| describe(&d, &ident(&d)?, true, output))
    {
        infos.insert(0, info);
    }
    infos
}

/// Every audio system on this machine with its devices. Enumerating can take a moment (some
/// systems probe each device): call it when the settings window opens, not every frame.
pub fn audio_systems() -> Vec<AudioSystem> {
    let default_id = cpal::default_host().id();
    cpal::available_hosts()
        .into_iter()
        .filter_map(|id| {
            let host = cpal::host_from_id(id).ok()?;
            let (outputs, inputs) = (listed(&host, true), listed(&host, false));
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

/// The output (or input) device of `host` that the saved `name` means ([`find_saved`]), else its default device.
pub(crate) fn device(host: &cpal::Host, name: Option<&str>, output: bool) -> Option<cpal::Device> {
    let Some(want) = name else { return default_device(host, output) };
    let own = own_default(host, output);
    if own.as_ref().and_then(device_name).as_deref() == Some(want) {
        return own;
    }
    let devices = if output { host.output_devices().ok() } else { host.input_devices().ok() };
    let found = devices.and_then(|list| find_saved(want, list, ident));
    if found.is_some() {
        return found;
    }
    log::warn!("audio device `{want}` is not available; using the default");
    default_device(host, output)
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
            id: String::new(),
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
        let fallback = device(&h, Some("No Such Device 1234"), true).as_ref().and_then(device_name);
        assert_eq!(fallback, h.default_output_device().as_ref().and_then(device_name));
    }

    /// The names a list of `(name, id)` devices goes by, beside a default of its own.
    fn names(own_default: Option<(&str, &str)>, devices: &[(&str, &str)]) -> Vec<String> {
        let devices: Vec<Ident> = devices.iter().copied().map(ident_of).collect();
        list_names(own_default.map(ident_of).as_ref(), &devices)
    }

    fn ident_of((name, id): (&str, &str)) -> Ident {
        Ident { name: name.into(), id: id.into() }
    }

    /// ALSA's list with PipeWire: `sysdefault`, the card itself, has the name cpal gives the
    /// default, so a saved default opened the card instead, past PipeWire and at its own buffer.
    #[test]
    fn the_defaults_name_means_no_other_device() {
        let server = "Default ALSA Output (currently PipeWire Media Server)";
        let listed = names(Some(("Default Audio Device", "default")), &[("Default Audio Device", "sysdefault"), (server, "default")]);
        assert!(!listed.iter().any(|n| n == "Default Audio Device"), "{listed:?}");
        assert!(listed.iter().any(|n| n == server), "a name of its own stays: {listed:?}");
    }

    #[test]
    fn every_listed_name_means_one_device() {
        let listed = names(None, &[("Scarlett", "hw:0"), ("Speakers", "hw:1"), ("Scarlett", "plughw:0"), ("Scarlett", "front:0")]);
        let distinct: std::collections::HashSet<&String> = listed.iter().collect();
        assert_eq!(distinct.len(), listed.len(), "{listed:?}");
        assert_eq!(listed.first().map(String::as_str), Some("Scarlett"), "a saved name still opens the device it did");
    }

    /// A saved choice opens its device as long as that is there, whichever others are gone, and
    /// the settings window shows that device's rates and buffers. Once the other device of its
    /// name was gone, the default opened instead. Also with a device whose own name is what
    /// another one gets with its id added.
    #[test]
    fn a_saved_device_is_found_when_others_are_gone() {
        let clash = [("USB Audio", "a"), ("USB Audio", "b"), ("USB Audio (b)", "c")];
        for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            let devices = order.map(|i| clash[i]);
            for (saved, (own_name, id)) in names(None, &devices).iter().zip(devices) {
                assert!(own_name != "USB Audio (b)" || saved == own_name, "a name of its own stays: {saved}");
                for gone in 0..8 {
                    let left: Vec<_> = devices.into_iter().enumerate().filter(|(i, _)| gone & (1 << i) == 0).map(|(_, d)| d).collect();
                    let opened = find_saved(saved, left.iter(), |d| Some(ident_of(**d))).map(|d| d.1);
                    if left.iter().any(|d| d.1 == id) {
                        assert_eq!(opened, Some(id), "{saved} of {left:?}");
                    }
                    let infos: Vec<DeviceInfo> = left.iter().zip(names(None, &left)).map(|(d, name)| info(&name, d.1)).collect();
                    assert_eq!(saved_device(&infos, saved).map(|d| d.id.as_str()), opened, "{saved} of {left:?}");
                }
            }
        }
    }

    /// Two devices of one name: the window says which one is open, not which one was chosen.
    #[test]
    fn the_open_device_is_told_from_another_of_its_name() {
        let saved = names(None, &[("USB Audio", "a"), ("USB Audio", "b")]).pop().unwrap();
        assert_eq!(open_name("USB Audio", "b", Some(&saved)), saved);
        assert_ne!(open_name("USB Audio", "a", Some(&saved)), saved, "the default opened instead");
    }

    /// A listed device with no more than a name and an id.
    fn info(name: &str, id: &str) -> DeviceInfo {
        DeviceInfo {
            name: name.into(),
            id: id.into(),
            is_default: false,
            max_channels: 2,
            sample_rates: vec![48_000],
            buffer_min: None,
            buffer_max: None,
        }
    }

    #[test]
    fn enumeration_does_not_fail() {
        let systems = audio_systems();
        // Every listed system has a name; on a machine without audio the lists are just empty.
        assert!(systems.iter().all(|s| !s.name.is_empty()));
        assert!(systems.iter().filter(|s| s.is_default).count() <= 1);
    }
}
