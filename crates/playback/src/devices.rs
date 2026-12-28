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
    /// Only the name is known: an installed ASIO driver listed while another one is open, so it
    /// cannot be loaded to read it (see [`audio_systems`]). Its channels (0 here), rates (none)
    /// and buffer range (none) are read once it is opened, or listed while no ASIO driver is.
    pub name_only: bool,
}

impl DeviceInfo {
    /// A device known by its name only.
    fn name_only(name: &str) -> DeviceInfo {
        DeviceInfo {
            name: name.to_string(),
            is_default: false,
            max_channels: 0,
            sample_rates: Vec::new(),
            buffer_min: None,
            buffer_max: None,
            name_only: true,
        }
    }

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
    Some(DeviceInfo { is_default: default_name == Some(name.as_str()), name, max_channels, sample_rates, buffer_min, buffer_max, name_only: false })
}

/// Every audio system on this machine with its devices. Enumerating can take a moment (some
/// systems probe each device): call it when the settings window opens, not every frame.
///
/// `in_use` are the audio systems the open output and input run on (the systems the devices were
/// opened on, not the ones chosen since), none when nothing is open. ASIO cannot list its
/// drivers while this process holds one: cpal loads each driver in turn to read what it offers,
/// ASIO allows one loaded driver per process, and cpal ends the list at the first other driver.
/// So while ASIO is in use, its list is what is known of its drivers (the last list taken while
/// none was open, and the open one as it was opened), brought up to date with what can still be
/// listed, and completed by name with the other installed drivers (see [`remember`]).
pub fn audio_systems(in_use: &[&str]) -> Vec<AudioSystem> {
    let default_id = cpal::default_host().id();
    cpal::available_hosts()
        .into_iter()
        .filter_map(|id| {
            let host = cpal::host_from_id(id).ok()?;
            let (outputs, inputs) = list(&host);
            let name = id.name();
            let (outputs, inputs) = if lists_only_when_idle(name) {
                let held = in_use.iter().any(|u| u.eq_ignore_ascii_case(name));
                let installed = if held { installed(name) } else { None };
                remember(name, outputs, inputs, held, installed.as_deref())
            } else {
                (outputs, inputs)
            };
            Some(AudioSystem { name: name.to_string(), is_default: id == default_id, outputs, inputs })
        })
        .collect()
}

/// The output and input devices `host` lists now.
fn list(host: &cpal::Host) -> (Vec<DeviceInfo>, Vec<DeviceInfo>) {
    let def_out = host.default_output_device().as_ref().and_then(device_name);
    let def_in = host.default_input_device().as_ref().and_then(device_name);
    let outputs = host.output_devices().map(|ds| ds.filter_map(|d| describe(&d, def_out.as_deref(), true)).collect()).unwrap_or_default();
    let inputs = host.input_devices().map(|ds| ds.filter_map(|d| describe(&d, def_in.as_deref(), false)).collect()).unwrap_or_default();
    (outputs, inputs)
}

/// Whether audio system `system` lists its devices only while none of them is open in this
/// process (see [`audio_systems`]).
fn lists_only_when_idle(system: &str) -> bool {
    system.eq_ignore_ascii_case("ASIO")
}

/// The drivers installed for audio system `system`, by name and in the order its listing takes
/// them, read without loading any; `None` where they cannot be read that way (only ASIO can, in a
/// build with the `asio` feature on Windows).
fn installed(system: &str) -> Option<Vec<String>> {
    #[cfg(all(target_os = "windows", feature = "asio"))]
    if system.eq_ignore_ascii_case("ASIO") {
        // The ASIO SDK's driver list, read from the registry. cpal's ASIO listing takes its names
        // from this same call, before loading each driver, so they are its device names; the call
        // loads no driver, and cpal already makes it while one is open.
        return Some(asio_sys::Asio::new().driver_names()).filter(|names| !names.is_empty());
    }
    let _ = system;
    None
}

/// What is known of each audio system that lists only while idle: `(system, outputs, inputs)`.
static LISTED: std::sync::Mutex<Vec<(String, Vec<DeviceInfo>, Vec<DeviceInfo>)>> = std::sync::Mutex::new(Vec::new());

/// What to show for `system`, which lists only while idle, given what it listed now; and keep
/// what is known for the next time. `held`: one of its devices is open, so the list may have ended
/// early, and what is kept is completed with it rather than replaced. `installed`: its installed
/// drivers by name, when they can be read (see [`installed`]); while held, a driver that is
/// neither listed nor known is shown by name only.
fn remember(
    system: &str,
    outputs: Vec<DeviceInfo>,
    inputs: Vec<DeviceInfo>,
    held: bool,
    installed: Option<&[String]>,
) -> (Vec<DeviceInfo>, Vec<DeviceInfo>) {
    let mut listed = LISTED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (outputs, inputs) = match listed.iter().find(|(s, ..)| s == system) {
        Some((_, kept_out, kept_in)) if held => (remembered(kept_out, outputs), remembered(kept_in, inputs)),
        _ => (outputs, inputs),
    };
    listed.retain(|(s, ..)| s != system);
    listed.push((system.to_string(), outputs.clone(), inputs.clone()));
    drop(listed);
    match installed {
        Some(names) if held => with_installed(outputs, inputs, names),
        _ => (outputs, inputs),
    }
}

/// After `device` was chosen to be opened: when its audio system lists only while idle, keep what
/// the device offers, so that the settings window shows it while it is open. cpal read that when
/// it found the device; this loads no driver, so opening costs nothing more (the other drivers are
/// not listed before opening: each would be loaded in turn on the launch path).
///
/// `output` is the direction the device was opened for, and `from_default` whether it came from
/// the default lookup (no device chosen, or the chosen one not found; see [`device`]): then it is
/// the default of that direction, whichever driver a listing would have taken for it.
pub(crate) fn keep_opened(device: &cpal::Device, output: bool, from_default: bool) {
    let Some(name) = device.id().ok().map(|id| id.host().name()).filter(|name| lists_only_when_idle(name)) else {
        return;
    };
    let outputs = describe(device, None, true).into_iter().collect();
    let inputs = describe(device, None, false).into_iter().collect();
    remember_opened(name, outputs, inputs, from_default.then_some(output));
}

/// The audio system (cpal host name) `device` runs on.
pub(crate) fn system_of(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.host().name().to_string())
}

/// [`remember`] what an opened device offers (`outputs`, `inputs`: the device, described without
/// knowing the default). Whether it is the default is kept from what is known of it: the default
/// a listing found stays the default (an installed driver that cannot be loaded is not listed,
/// and is not the one the default opens). A device nothing is known of is not marked.
///
/// `default_of`: the direction (`true`: output) in which the device came from the default lookup,
/// if it did. It is then the default of that direction, and no other kept device is.
fn remember_opened(
    system: &str,
    mut outputs: Vec<DeviceInfo>,
    mut inputs: Vec<DeviceInfo>,
    default_of: Option<bool>,
) -> (Vec<DeviceInfo>, Vec<DeviceInfo>) {
    {
        let listed = LISTED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, kept_out, kept_in)) = listed.iter().find(|(s, ..)| s == system) {
            for (now, kept) in [(&mut outputs, kept_out), (&mut inputs, kept_in)] {
                for d in now.iter_mut() {
                    d.is_default = kept.iter().any(|k| k.name == d.name && k.is_default);
                }
            }
        }
    }
    if let Some(output) = default_of {
        // `remembered` clears the mark on the kept devices this list does not describe.
        for d in if output { &mut outputs } else { &mut inputs } {
            d.is_default = true;
        }
    }
    remember(system, outputs, inputs, true, None)
}

/// The devices `kept` from a whole list, brought up to date with a list `now` that may have ended
/// early: in the kept order, each as `now` describes it if it is there, then what only `now` has.
/// A device that is in neither is not there. When `now` marks a default, no kept device that `now`
/// does not describe stays marked: the default is the one `now` found.
fn remembered(kept: &[DeviceInfo], now: Vec<DeviceInfo>) -> Vec<DeviceInfo> {
    let now_has_default = now.iter().any(|n| n.is_default);
    let mut out: Vec<DeviceInfo> = kept
        .iter()
        .map(|k| match now.iter().find(|n| n.name == k.name) {
            Some(n) => n.clone(),
            None => DeviceInfo { is_default: k.is_default && !now_has_default, ..k.clone() },
        })
        .collect();
    out.extend(now.into_iter().filter(|n| !kept.iter().any(|k| k.name == n.name)));
    out
}

/// Lists known while a driver is held, set against the drivers `installed`: one known in neither
/// list is added to both by name only (which directions it has is read when it is loaded), one no
/// longer installed goes, and the order is the installed order. When neither list marks a default,
/// the first is the default, as cpal's default is the first driver it lists.
fn with_installed(mut outputs: Vec<DeviceInfo>, mut inputs: Vec<DeviceInfo>, installed: &[String]) -> (Vec<DeviceInfo>, Vec<DeviceInfo>) {
    let unknown: Vec<&String> = installed.iter().filter(|n| !outputs.iter().chain(&inputs).any(|d| &d.name == *n)).collect();
    for name in unknown {
        outputs.push(DeviceInfo::name_only(name));
        inputs.push(DeviceInfo::name_only(name));
    }
    for list in [&mut outputs, &mut inputs] {
        list.retain(|d| installed.contains(&d.name));
        list.sort_by_key(|d| installed.iter().position(|n| *n == d.name));
        if !list.iter().any(|d| d.is_default)
            && let Some(first) = list.first_mut()
        {
            first.is_default = true;
        }
    }
    (outputs, inputs)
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

/// The named output (or input) device of `host`, else its default device; with whether it is the
/// default lookup's (no name was given, or no device has the name given).
pub(crate) fn device(host: &cpal::Host, name: Option<&str>, output: bool) -> Option<(cpal::Device, bool)> {
    if let Some(want) = name {
        let found = if output { host.output_devices().ok() } else { host.input_devices().ok() }
            .and_then(|mut ds| ds.find(|d| device_name(d).as_deref() == Some(want)));
        if let Some(found) = found {
            return Some((found, false));
        }
        log::warn!("audio device `{want}` is not available; using the default");
    }
    (if output { host.default_output_device() } else { host.default_input_device() }).map(|d| (d, true))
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
            name_only: false,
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
        let found = device(&h, Some("No Such Device 1234"), true);
        assert!(found.as_ref().is_none_or(|(_, from_default)| *from_default), "a device that is not there is the default lookup's");
        let fallback = found.as_ref().map(|(d, _)| d).and_then(device_name);
        assert_eq!(fallback, h.default_output_device().as_ref().and_then(device_name));
    }

    /// A device as a listing describes it, for the tests of systems that list only while idle.
    fn listed(name: &str, max_channels: u16) -> DeviceInfo {
        DeviceInfo {
            name: name.into(),
            is_default: name == "A",
            max_channels,
            sample_rates: vec![48_000],
            buffer_min: Some(64),
            buffer_max: Some(1024),
            name_only: false,
        }
    }

    /// Names and channel counts of a list, and whether each is known by name only.
    fn shown(l: &[DeviceInfo]) -> Vec<(String, u16, bool)> {
        l.iter().map(|d| (d.name.clone(), d.max_channels, d.name_only)).collect()
    }

    fn expect(l: &[(&str, u16, bool)]) -> Vec<(String, u16, bool)> {
        l.iter().map(|(n, c, o)| ((*n).to_string(), *c, *o)).collect()
    }

    /// The names of the devices of a list that are marked as the default.
    fn defaults(l: &[DeviceInfo]) -> Vec<&str> {
        l.iter().filter(|d| d.is_default).map(|d| d.name.as_str()).collect()
    }

    #[test]
    fn a_system_that_lists_only_while_idle_keeps_its_devices_while_one_is_in_use() {
        // A name of its own: the memory is shared by the whole process.
        let system = "test: lists only while idle";
        // Listed while nothing is open: that is the list.
        let (out, ins) = remember(system, vec![listed("A", 2), listed("B", 8), listed("C", 4)], vec![listed("B", 8)], false, None);
        assert_eq!(shown(&out), expect(&[("A", 2, false), ("B", 8, false), ("C", 4, false)]));
        assert_eq!(shown(&ins), expect(&[("B", 8, false)]));
        // B is open: the system lists nothing past the first other driver, here nothing at all.
        let (out, ins) = remember(system, Vec::new(), Vec::new(), true, None);
        assert_eq!(shown(&out), expect(&[("A", 2, false), ("B", 8, false), ("C", 4, false)]), "every device is still offered");
        assert_eq!(shown(&ins), expect(&[("B", 8, false)]));
        assert_eq!(out.iter().filter(|d| d.is_default).count(), 1);
        // What it does list is as it is now, in its place; a driver installed meanwhile is added.
        let (out, _) = remember(system, vec![listed("A", 4), listed("D", 2)], Vec::new(), true, None);
        assert_eq!(shown(&out), expect(&[("A", 4, false), ("B", 8, false), ("C", 4, false), ("D", 2, false)]));
        // Listed again with nothing open: B was removed meanwhile, and is gone from then on.
        let (out, _) = remember(system, vec![listed("A", 4), listed("C", 4)], Vec::new(), false, None);
        assert_eq!(shown(&out), expect(&[("A", 4, false), ("C", 4, false)]));
        let (out, _) = remember(system, Vec::new(), Vec::new(), true, None);
        assert_eq!(shown(&out), expect(&[("A", 4, false), ("C", 4, false)]));
        // Only ASIO lists this way; the others list what is there whatever is open.
        assert!(lists_only_when_idle("ASIO") && !lists_only_when_idle("WASAPI") && !lists_only_when_idle("CoreAudio"));
    }

    /// Launched straight into an ASIO driver, nothing was listed before it opened (listing loads
    /// every installed driver in turn, on the launch path): the settings window
    /// still offers every installed driver, the open one with what it offers, the others by name.
    #[test]
    fn a_system_opened_without_a_listing_still_offers_every_installed_driver() {
        let system = "test: opened without a listing";
        let installed = ["A", "B", "C"].map(String::from);
        // B is opened: what is known of it is what cpal read when it found it.
        remember(system, vec![listed("B", 10)], vec![listed("B", 10)], true, None);
        // The settings window lists while B is open, and the listing ends at the first other driver.
        let (out, ins) = remember(system, Vec::new(), Vec::new(), true, Some(&installed));
        assert_eq!(shown(&out), expect(&[("A", 0, true), ("B", 10, false), ("C", 0, true)]));
        assert_eq!(shown(&ins), shown(&out));
        assert_eq!(out.iter().filter(|d| d.is_default).map(|d| d.name.as_str()).collect::<Vec<_>>(), ["A"], "the first is the default");
        // Known by name only: nothing is offered that was not read from the driver.
        assert!(out.iter().filter(|d| d.name_only).all(|d| d.sample_rates.is_empty() && d.buffer_min.is_none() && d.buffer_max.is_none()));
        // The names only complete the list shown; they are not kept as what is known.
        let (out, _) = remember(system, Vec::new(), Vec::new(), true, None);
        assert_eq!(shown(&out), expect(&[("B", 10, false)]));
    }

    /// What a listing taken while nothing was open says of a driver wins over its name: a driver
    /// it found output-only is not offered as an input. A driver no longer installed goes.
    #[test]
    fn installed_names_complete_only_the_drivers_nothing_is_known_of() {
        let system = "test: names complete what is known";
        remember(system, vec![listed("A", 2), listed("B", 8), listed("C", 2)], vec![listed("B", 8)], false, None);
        let installed = ["A", "B", "D"].map(String::from);
        let (out, ins) = remember(system, Vec::new(), Vec::new(), true, Some(&installed));
        assert_eq!(shown(&out), expect(&[("A", 2, false), ("B", 8, false), ("D", 0, true)]));
        assert_eq!(shown(&ins), expect(&[("B", 8, false), ("D", 0, true)]));
        assert_eq!(ins.iter().filter(|d| d.is_default).count(), 1);
    }

    /// The working driver is the default and one listed before it cannot be loaded (cpal leaves
    /// it out): once the default is opened it stays the default, and the other one, completed by
    /// name, is not taken for it.
    #[test]
    fn an_opened_driver_keeps_being_the_default_a_listing_found() {
        let system = "test: opened default stays the default";
        let installed = ["A", "B"].map(String::from);
        let mut b = listed("B", 8);
        b.is_default = true;
        remember(system, vec![b.clone()], vec![b], false, None);
        remember_opened(system, vec![listed("B", 10)], vec![listed("B", 10)], None);
        let (out, ins) = remember(system, Vec::new(), Vec::new(), true, Some(&installed));
        assert_eq!(shown(&out), expect(&[("A", 0, true), ("B", 10, false)]));
        for l in [&out, &ins] {
            assert_eq!(defaults(l), ["B"]);
        }
        // Nothing known of it: not marked, and the first installed one is taken for the default.
        let system = "test: opened without anything known";
        remember_opened(system, vec![listed("B", 10)], Vec::new(), None);
        let (out, _) = remember(system, Vec::new(), Vec::new(), true, Some(&installed));
        assert_eq!(defaults(&out), ["A"]);
        // The kept list never holds two defaults: B was marked while A could not load; once A is
        // connected, opened and listed as the default, B is not the default any more.
        let system = "test: one default after a listing";
        let mut b = listed("B", 8);
        b.is_default = true;
        remember(system, vec![b.clone()], vec![b], false, None);
        // A is connected and opened; the listing while it is open finds it, as the first driver.
        remember_opened(system, vec![listed("A", 2)], vec![listed("A", 2)], None);
        let (out, ins) = remember(system, vec![listed("A", 2)], vec![listed("A", 2)], true, Some(&installed));
        for l in [&out, &ins] {
            assert_eq!(defaults(l), ["A"]);
        }
        // And what is kept holds the one default too.
        let (out, _) = remember(system, Vec::new(), Vec::new(), true, None);
        assert_eq!(defaults(&out), ["A"]);
        // A listing that marks no default leaves the mark of the kept devices it does not describe.
        let (out, _) = remember(system, vec![listed("C", 2)], Vec::new(), true, None);
        assert_eq!(shown(&out), expect(&[("B", 8, false), ("A", 2, false), ("C", 2, false)]));
        assert_eq!(defaults(&out), ["A"]);
    }

    /// The default lookup opened the second installed driver (the first cannot load) and nothing
    /// was listed before: it is the default of its direction, not the first installed driver.
    #[test]
    fn the_driver_the_default_opened_is_the_default_when_nothing_was_listed() {
        let system = "test: default opened, nothing listed";
        let installed = ["A", "B", "C"].map(String::from);
        remember_opened(system, vec![listed("B", 10)], vec![listed("B", 10)], Some(true));
        let (out, ins) = remember(system, Vec::new(), Vec::new(), true, Some(&installed));
        assert_eq!(shown(&out), expect(&[("A", 0, true), ("B", 10, false), ("C", 0, true)]));
        assert_eq!(defaults(&out), ["B"]);
        // The input direction was not opened: nothing says what its default is.
        assert_eq!(defaults(&ins), ["A"]);
        // A driver opened by name does not take the mark from the default a listing found.
        let system = "test: named driver opened";
        let mut a = listed("A", 2);
        a.is_default = true;
        remember(system, vec![a, listed("B", 8)], Vec::new(), false, None);
        remember_opened(system, vec![listed("B", 10)], Vec::new(), None);
        let (out, _) = remember(system, Vec::new(), Vec::new(), true, Some(&installed));
        assert_eq!(defaults(&out), ["A"]);
        // When the default lookup opens B, A stops being the default.
        remember_opened(system, vec![listed("B", 10)], Vec::new(), Some(true));
        let (out, _) = remember(system, Vec::new(), Vec::new(), true, Some(&installed));
        assert_eq!(defaults(&out), ["B"]);
    }

    #[test]
    fn enumeration_does_not_fail() {
        let systems = audio_systems(&[]);
        // Every listed system has a name; on a machine without audio the lists are just empty.
        assert!(systems.iter().all(|s| !s.name.is_empty()));
        assert!(systems.iter().filter(|s| s.is_default).count() <= 1);
    }
}
