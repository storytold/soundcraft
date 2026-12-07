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
pub(crate) const FORMATS: [cpal::SampleFormat; 4] =
    [cpal::SampleFormat::F32, cpal::SampleFormat::I32, cpal::SampleFormat::I24, cpal::SampleFormat::I16];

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
/// away, and `StreamInvalidated` explicitly requires the stream to be rebuilt. Neither is left as a
/// dead stream silently logging: a device that went away is reported for the user to reconnect,
/// and an invalidated stream on a present device (see [`stream_reset`]) is reopened by SoundCraft
/// itself, on every audio system. A rerouted default device
/// (`DeviceChanged`) keeps playing, and an xrun is transient, so neither is a lost stream.
/// `HostUnavailable`, `DeviceBusy` and `BackendError` stay log-only until their retry/rebuild
/// policies exist.
pub(crate) fn stream_lost(e: &cpal::Error) -> bool {
    // ErrorKind is non-exhaustive; an equality test avoids a wildcard match arm.
    let kind = e.kind();
    kind == cpal::ErrorKind::DeviceNotAvailable || kind == cpal::ErrorKind::StreamInvalidated
}

/// True when a lost stream (see [`stream_lost`]) is still on a present device that asked for the
/// stream to be rebuilt (`StreamInvalidated`). Any audio system can report it: cpal reports an
/// ASIO driver's reset request this way (for example after the buffer size changed in the driver's
/// own settings), and Core Audio a device whose sample rate another app changed. The device can be
/// reopened at once; `DeviceNotAvailable` means it went away.
pub(crate) fn stream_reset(e: &cpal::Error) -> bool {
    e.kind() == cpal::ErrorKind::StreamInvalidated
}

/// The device's configuration at `sample_rate` in the best sample format these streams convert.
/// cpal 0.18 can pick a default configuration with `F64`, so a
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

/// Whether the input opens before the output under audio system `host`, with `names` reading the
/// output and input device names: where the audio system calls a device's input and output
/// callbacks one after the other in each device cycle, in the order the streams opened (ASIO,
/// Core Audio), and the input and output are that one device. The output callback then mixes the
/// input of the same cycle. WASAPI and the others run the two on their own threads, and two
/// devices run on their own clocks: the order gains nothing there, and the input waits for the
/// first record or monitor instead (an input opened at launch lights the microphone indicator).
///
/// Reading the names lists the host's devices, on the UI thread at every open and reopen, so the
/// audio system is checked first and `names` is called only on ASIO and Core Audio.
fn opens_first(host: &str, names: impl FnOnce() -> (Option<String>, Option<String>)) -> bool {
    in_open_order(host) && {
        let (output, input) = names();
        output.is_some() && output == input
    }
}

/// Open the input and the output under audio system `host`, the input first where
/// [`opens_first`] holds. `find` looks up the output (`true`) or input device, `name` names one,
/// and `open_output` gets the output device when it was found here, else `None` and looks it up
/// itself, as it always did on WASAPI and the others (nothing is looked up here for them).
///
/// Before the input opens first, `set_rate` gets the output device and brings its driver to the
/// rate about to open; when it tried (`true`), both devices are looked up again. A device looked up
/// is what its driver reported then: cpal's ASIO host keeps the channel counts and the buffer
/// range it read while listing, at the rate the driver ran at. An RME Fireface UFX on its own ASIO
/// driver offers 30 inputs and outputs and 256 frames at 48 kHz, but 22 and only 512 frames at
/// 96 kHz (Windows 11, its buffer setting at 256). An input opened at 96 kHz on the device
/// listed at 48 kHz asked for the 30 inputs and was refused ("input parameter invalid"), and the
/// output then opened alone. Listed again at the new rate, both open with what the driver offers.
///
/// Both devices are found before either stream opens. On ASIO an open stream keeps its driver
/// loaded, and while one driver is loaded cpal 0.18's ASIO host loads no other: its device list
/// ends at the first other driver it comes to (`DriverAlreadyExists` in `host/asio/device.rs`),
/// and the default devices come from that list. An output looked up after the input opened could
/// be missing, and the player then fell back to the silent clock. A stream opened on a device
/// found earlier loads its driver by name, which gives the driver already loaded.
pub(crate) fn open_in_order<D, I, O>(
    host: &str,
    find: impl Fn(bool) -> Option<D>,
    name: impl Fn(&D) -> Option<String>,
    set_rate: impl FnOnce(&D) -> bool,
    open_input: impl FnOnce(&D) -> Option<I>,
    open_output: impl FnOnce(Option<&D>) -> O,
) -> (O, Option<I>) {
    let mut found = None;
    let first = opens_first(host, || {
        let (output, input) = (find(true), find(false));
        let names = (output.as_ref().and_then(&name), input.as_ref().and_then(&name));
        found = output.zip(input);
        names
    });
    let mut found = found.filter(|_| first).map(|(output, input)| (output, Some(input)));
    if let Some((output, _)) = &found
        && set_rate(output)
    {
        // Listed again, the two must still be the one device: an input that is another device
        // now (the chosen one went away meanwhile and the lookup fell back) is not opened first.
        let (output, input) = (find(true), find(false));
        let same = output.as_ref().and_then(&name).is_some_and(|o| input.as_ref().and_then(&name).is_some_and(|i| i == o));
        found = output.map(|output| (output, input.filter(|_| same)));
    }
    let (output, input) = found.map_or((None, None), |(output, input)| (Some(output), input));
    let input = input.as_ref().and_then(open_input);
    (open_output(output.as_ref()), input)
}

fn in_open_order(host: &str) -> bool {
    matches!(host, "ASIO" | "CoreAudio")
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

/// The device the user chose in `cfg` that is not there now: its audio system, or its output or
/// input device (by name). `None` when every choice is present, or nothing was chosen (the
/// defaults are no choice). An automatic reopen (after a device reset) checks this before opening
/// anything, so that a device unplugged under a running stream is waited for instead of replaced
/// with the default (see `SoundApp::reopen_audio`): Pro Tools keeps unavailable hardware in the
/// session as inactive (Reference Guide p. 58) and asks the user for another Playback Engine
/// rather than choosing one (p. 107).
///
/// Looking a device up lists the audio system's devices. On ASIO cpal 0.18 loads each driver in
/// the list (ASIOInit/ASIOExit) up to the one named, and lists nothing while another driver is
/// loaded: call it with no ASIO stream open, as the reopen does after closing the old streams.
pub fn missing_choice(cfg: &AudioConfig) -> Option<String> {
    let system = cfg.system.as_deref();
    let id = system.map(|want| cpal::available_hosts().into_iter().find(|id| id.name().eq_ignore_ascii_case(want)));
    let host = match id {
        Some(None) => None,
        Some(Some(id)) => cpal::host_from_id(id).ok(),
        None => Some(cpal::default_host()),
    };
    first_missing(cfg, host.is_some(), |name, output| {
        host.as_ref().is_some_and(|host| {
            if output { host.output_devices().ok() } else { host.input_devices().ok() }
                .is_some_and(|mut ds| ds.any(|d| device_name(&d).as_deref() == Some(name)))
        })
    })
}

/// The first choice of `cfg` that is missing (see [`missing_choice`]): its audio system when
/// `system_present` is false, else the output, then the input device `present` cannot find
/// (`present(name, output)`).
fn first_missing(cfg: &AudioConfig, system_present: bool, present: impl Fn(&str, bool) -> bool) -> Option<String> {
    if let Some(system) = cfg.system.as_deref().filter(|_| !system_present) {
        return Some(system.to_string());
    }
    if let Some(output) = cfg.output.as_deref().filter(|name| !present(name, true)) {
        return Some(output.to_string());
    }
    cfg.input.as_deref().filter(|name| !present(name, false)).map(str::to_string)
}

#[test]
fn a_missing_choice_is_the_first_chosen_thing_not_there() {
    let cfg = |system: Option<&str>, output: Option<&str>, input: Option<&str>| AudioConfig {
        system: system.map(Into::into),
        output: output.map(Into::into),
        input: input.map(Into::into),
        ..AudioConfig::default()
    };
    let ufx_gone = |name: &str, _output: bool| name != "ASIO Fireface USB";
    let ufx = cfg(Some("ASIO"), Some("ASIO Fireface USB"), Some("ASIO Fireface USB"));
    assert_eq!(first_missing(&ufx, true, ufx_gone), Some("ASIO Fireface USB".into()));
    assert_eq!(first_missing(&ufx, true, |_, _| true), None, "back");
    assert_eq!(first_missing(&ufx, false, |_, _| true), Some("ASIO".into()), "the audio system first");
    assert_eq!(first_missing(&cfg(Some("ASIO"), None, None), true, |_, _| false), None, "the defaults are no choice");
    let split = cfg(None, Some("Speakers"), Some("ASIO Fireface USB"));
    assert_eq!(first_missing(&split, true, ufx_gone), Some("ASIO Fireface USB".into()), "a chosen input counts too");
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
    fn the_input_opens_first_only_on_the_output_device() {
        // (audio system, output, input, opens first?)
        let cases = [
            ("CoreAudio", Some("Fireface UFX (23693403)"), Some("Fireface UFX (23693403)"), true),
            ("ASIO", Some("RME Fireface UFX"), Some("RME Fireface UFX"), true),
            // A fresh macOS setup: built-in speakers out, an interface in. Two devices gain nothing
            // from the order, and an input opened at launch lights the microphone indicator.
            ("CoreAudio", Some("Mac mini Speakers"), Some("Fireface UFX (23693403)"), false),
            ("CoreAudio", Some("Fireface UFX (23693403)"), None, false),
            ("CoreAudio", None, Some("Fireface UFX (23693403)"), false),
            ("WASAPI", Some("Same Name"), Some("Same Name"), false),
        ];
        for (host, output, input, first) in cases {
            let names = || (output.map(str::to_owned), input.map(str::to_owned));
            assert_eq!(opens_first(host, names), first, "{host}: {output:?} / {input:?}");
        }
    }

    #[test]
    fn the_devices_are_not_listed_where_the_order_does_not_apply() {
        // Naming the devices lists them (on the UI thread, at every open). Where callbacks do not
        // run in open order the answer is false whatever the devices are, so they are not listed.
        for host in ["WASAPI", "ALSA", "JACK"] {
            let listed = std::cell::Cell::new(false);
            let names = || {
                listed.set(true);
                (Some("Same Name".to_owned()), Some("Same Name".to_owned()))
            };
            assert!(!opens_first(host, names), "{host}");
            assert!(!listed.get(), "{host}: the devices were listed");
        }
        let listed = std::cell::Cell::new(false);
        let names = || {
            listed.set(true);
            (Some("RME Fireface UFX".to_owned()), Some("RME Fireface UFX".to_owned()))
        };
        assert!(opens_first("ASIO", names));
        assert!(listed.get(), "ASIO compares the devices");
    }

    #[test]
    fn the_output_opens_on_the_device_found_before_the_input_opened() {
        // An open stream keeps its ASIO driver loaded, and cpal's ASIO host stops listing devices
        // at the first other driver while one is loaded: here, as on the Windows machine that
        // showed it, nothing is found once the input is open.
        let held = std::cell::Cell::new(false);
        let found_while_held = std::cell::Cell::new(false);
        let find = |_output: bool| {
            found_while_held.set(found_while_held.get() || held.get());
            (!held.get()).then_some("ASIO4ALL v2")
        };
        let name = |d: &&str| Some((*d).to_owned());
        let open_input = |d: &&'static str| {
            held.set(true);
            Some(*d)
        };
        let open_output = |d: Option<&&'static str>| d.copied();
        let (output, input) = open_in_order("ASIO", find, name, |_| false, open_input, open_output);
        assert_eq!(input, Some("ASIO4ALL v2"), "the input opens first on the output's device");
        assert_eq!(output, input, "the output opens on the same device, not the default or none");
        assert!(!found_while_held.get(), "no device was looked up while the input held the driver");
    }

    /// A fake ASIO driver like the RME Fireface UFX on its own driver (Windows 11, its buffer
    /// setting at 256): 30 inputs and outputs and only 256 frames at single speed (44.1 and
    /// 48 kHz), 22 and only 512 frames at double speed (96 kHz). A device listed from it keeps what
    /// the driver offered then, as cpal's ASIO host does; a stream sets the driver's rate first and
    /// is then refused channels or a fixed buffer the driver no longer offers.
    struct RateBoundDriver {
        rate: std::cell::Cell<u32>,
    }

    /// What a listing read from [`RateBoundDriver`]: its rate, inputs, outputs and the one buffer
    /// size it allowed.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Listed {
        rate: u32,
        ins: u16,
        outs: u16,
        buffer: u32,
    }

    impl RateBoundDriver {
        fn offers(rate: u32) -> (u16, u16, u32) {
            if rate > 48_000 { (22, 22, 512) } else { (30, 30, 256) }
        }

        fn list(&self) -> Listed {
            let rate = self.rate.get();
            let (ins, outs, buffer) = Self::offers(rate);
            Listed { rate, ins, outs, buffer }
        }

        /// Open a stream at `rate` with `channels` and the 256 frames chosen when the listed
        /// range holds them, else the driver's default: the channels and the size it runs at.
        fn open(&self, listed: &Listed, rate: u32, channels: u16, input: bool) -> Result<(u16, u32), String> {
            let want = devices_buffer(Some(256), listed);
            self.rate.set(rate);
            let (ins, outs, buffer) = Self::offers(rate);
            if channels > if input { ins } else { outs } {
                return Err("input parameter invalid".into());
            }
            match want {
                cpal::BufferSize::Fixed(n) if n != buffer => Err(format!("Buffer size {n} is not in the supported range {buffer}..={buffer}")),
                _ => Ok((channels, buffer)),
            }
        }
    }

    fn devices_buffer(want: Option<u32>, listed: &Listed) -> cpal::BufferSize {
        buffer_size(want, &cpal::SupportedBufferSize::Range { min: listed.buffer, max: listed.buffer })
    }

    /// One open at `rate` on the driver: the input asks for every input the listing found (as
    /// `record::pick_input_config` does), the output for stereo.
    fn open_at(driver: &RateBoundDriver, rate: u32, set_rate: bool) -> (Result<(u16, u32), String>, Option<(u16, u32)>) {
        let find = |_output: bool| Some(driver.list());
        let name = |_: &Listed| Some("ASIO Fireface USB".to_owned());
        let settle = |d: &Listed| {
            let differs = set_rate && d.rate != rate;
            if differs {
                driver.rate.set(rate);
            }
            differs
        };
        let open_input = |d: &Listed| driver.open(d, rate, d.ins, true).ok();
        let open_output = |d: Option<&Listed>| driver.open(d.expect("found before the input opened"), rate, 2, false);
        open_in_order("ASIO", find, name, settle, open_input, open_output)
    }

    /// Measured on Windows 11 (RME native ASIO): Apply at 96 kHz from 48 kHz opened the input
    /// first on the device listed at 48 kHz, asking for its 30 inputs: "audio input not opened with
    /// the output: input parameter invalid", and the output ran alone. The driver is brought to the
    /// new rate and the device listed again first, so both open, at every step of a rate cycle,
    /// with the channels and the buffer the driver offers at that rate.
    #[test]
    fn after_a_rate_change_both_streams_open_with_what_the_driver_offers_at_the_new_rate() {
        let driver = RateBoundDriver { rate: std::cell::Cell::new(48_000) };
        for rate in [48_000, 96_000, 44_100, 48_000] {
            let (output, input) = open_at(&driver, rate, true);
            let (ins, _, buffer) = RateBoundDriver::offers(rate);
            assert_eq!(input, Some((ins, buffer)), "{rate} Hz: the input opens first with the inputs offered at this rate");
            assert_eq!(output, Ok((2, buffer)), "{rate} Hz: the output takes its first configuration, at the input's buffer");
            assert_eq!(driver.rate.get(), rate);
        }
        // Without bringing the driver to the rate first, the 96 kHz step fails as measured.
        let driver = RateBoundDriver { rate: std::cell::Cell::new(48_000) };
        let (output, input) = open_at(&driver, 96_000, false);
        assert_eq!(input, None, "30 inputs asked of a driver that offers 22");
        assert_eq!(output, Err("Buffer size 256 is not in the supported range 512..=512".into()));
    }

    /// A device listed at the rate about to open is not looked up again.
    #[test]
    fn the_devices_are_listed_again_only_after_the_rate_was_set() {
        let driver = RateBoundDriver { rate: std::cell::Cell::new(96_000) };
        let finds = std::cell::Cell::new(0);
        let find = |_output: bool| {
            finds.set(finds.get() + 1);
            Some(driver.list())
        };
        let name = |_: &Listed| Some("ASIO Fireface USB".to_owned());
        let (_, input) = open_in_order("ASIO", find, name, |d: &Listed| d.rate != 96_000, |d: &Listed| Some(d.ins), |_| ());
        assert_eq!((input, finds.get()), (Some(22), 2), "output and input, once each");
        let (_, input) = open_in_order("ASIO", find, name, |_: &Listed| true, |d: &Listed| Some(d.ins), |_| ());
        assert_eq!((input, finds.get()), (Some(22), 6), "listed again after the rate was set");
        // Where the order does not apply, the rate is not set here (the output sets it as before).
        let set = std::cell::Cell::new(false);
        let _ = open_in_order(
            "WASAPI",
            find,
            name,
            |_: &Listed| {
                set.set(true);
                true
            },
            |d: &Listed| Some(d.ins),
            |_| (),
        );
        assert!(!set.get());
    }

    /// Listed again after the rate was set, the input is another device (the chosen one went away
    /// in between and the lookup fell back to the default): it is not opened first, and the
    /// output opens on its own device as before.
    #[test]
    fn an_input_that_is_another_device_when_listed_again_is_not_opened_first() {
        let finds = std::cell::Cell::new(0);
        let find = |output: bool| {
            finds.set(finds.get() + 1);
            Some(if output || finds.get() <= 2 { "ASIO Fireface USB" } else { "ASIO4ALL v2" })
        };
        let name = |d: &&str| Some((*d).to_owned());
        let (output, input) = open_in_order("ASIO", find, name, |_| true, |d: &&str| Some(*d), |d: Option<&&str>| d.copied());
        assert_eq!((output, input), (Some("ASIO Fireface USB"), None));
        // Still one device: both open, the input first.
        let (output, input) =
            open_in_order("ASIO", |_| Some("ASIO Fireface USB"), name, |_| true, |d: &&str| Some(*d), |d: Option<&&str>| d.copied());
        assert_eq!((output, input), (Some("ASIO Fireface USB"), Some("ASIO Fireface USB")));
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
            range(2, 44_100, 48_000, cpal::SampleFormat::F64),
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
        let f64_only = [range(2, 44_100, 48_000, cpal::SampleFormat::F64)];
        assert!(supported_format_config(&f64_only, 48_000, 2).is_none(), "no supported format at this rate");
    }

    /// cpal 0.18 may name an F64 stereo default while the only format the callbacks decode is a
    /// wider F32 stream at another supported rate. The default-rate search finds nothing usable,
    /// so the output fallback retries at the session rate over any usable channel count; the mix
    /// already folds or copies channels and resamples.
    #[test]
    fn a_default_format_with_no_usable_same_rate_stream_falls_back_to_the_session_rate() {
        let configs = [range(2, 44_100, 44_100, cpal::SampleFormat::F64), range(8, 48_000, 48_000, cpal::SampleFormat::F32)];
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

    /// Only an invalidated stream counts as a reset that can be reopened at once; a device that
    /// went away, and errors that do not stop the stream, do not.
    #[test]
    fn only_an_invalidated_stream_is_a_reset() {
        let error = |kind| cpal::Error::with_message(kind, "test");
        assert!(stream_reset(&error(cpal::ErrorKind::StreamInvalidated)));
        for kind in [
            cpal::ErrorKind::DeviceNotAvailable,
            cpal::ErrorKind::DeviceChanged,
            cpal::ErrorKind::DeviceBusy,
            cpal::ErrorKind::HostUnavailable,
            cpal::ErrorKind::Xrun,
            cpal::ErrorKind::BackendError,
        ] {
            assert!(!stream_reset(&error(kind)), "{kind:?} is not a reset");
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
