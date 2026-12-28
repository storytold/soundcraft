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
    /// How WASAPI opens the input and output devices (Windows). Other audio systems ignore it.
    pub wasapi_mode: WasapiMode,
}

/// How WASAPI opens the devices. The mode is chosen in Setup › Playback Engine and applies to
/// the whole device: input and output both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WasapiMode {
    /// Through Windows' audio engine, at its mix format: other applications keep using the
    /// device.
    #[default]
    Shared,
    /// The device alone, at its own format (every channel, the session's rate where the device
    /// takes it); other applications can't use it meanwhile. Latency depends on the driver: it
    /// can be higher than in shared mode (#1942).
    Exclusive,
}

impl WasapiMode {
    /// The mode's name in settings, commands and logs.
    pub fn name(self) -> &'static str {
        match self {
            WasapiMode::Shared => "shared",
            WasapiMode::Exclusive => "exclusive",
        }
    }

    /// The mode a name means (`shared`, `exclusive`; any case).
    pub fn parse(s: &str) -> Option<WasapiMode> {
        [WasapiMode::Shared, WasapiMode::Exclusive].into_iter().find(|m| m.name().eq_ignore_ascii_case(s))
    }
}

/// Whether the devices of audio system `host` open in WASAPI exclusive mode: only on WASAPI, and
/// only when the user chose Exclusive.
pub fn exclusive_applies(mode: WasapiMode, host: &str) -> bool {
    mode == WasapiMode::Exclusive && host.eq_ignore_ascii_case("WASAPI")
}

/// Whether `cfg`'s devices open in WASAPI exclusive mode on this machine: its audio system (else
/// the default one) is WASAPI and Exclusive mode is chosen. Always false off Windows.
pub fn opens_exclusively(cfg: &AudioConfig) -> bool {
    if cfg.wasapi_mode != WasapiMode::Exclusive {
        return false;
    }
    #[cfg(windows)]
    {
        exclusive_applies(cfg.wasapi_mode, host(cfg).id().name())
    }
    #[cfg(not(windows))]
    {
        false
    }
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
    /// The rates (lowest, highest) it accepts, standard or not.
    #[serde(skip)]
    pub rate_ranges: Vec<(u32, u32)>,
    /// Buffer range the device reports (`None` when it does not say).
    pub buffer_min: Option<u32>,
    pub buffer_max: Option<u32>,
    /// A sound server may stand behind the device ([`behind_server`]): the shortest sizes of the
    /// range do not run.
    pub server: bool,
}

impl DeviceInfo {
    /// Standard buffer sizes the device runs with at `rate`: those inside its range (all of them
    /// when the range is unknown) that are not too short for a sound server.
    pub fn buffer_sizes(&self, rate: u32) -> Vec<u32> {
        let least = if self.server { server_buffer(rate) } else { 0 };
        STANDARD_BUFFERS
            .iter()
            .copied()
            .filter(|b| *b >= least && self.buffer_min.is_none_or(|m| *b >= m) && self.buffer_max.is_none_or(|m| *b <= m))
            .collect()
    }

    /// The rate a stream opens at when `wanted` are asked for in turn (the chosen rate, then the
    /// session's): the first the device offers. When it offers none it opens at a default of its
    /// own that is not known here; its lowest rate then, so [`DeviceInfo::buffer_sizes`] leaves
    /// out no size that may run.
    pub fn opening_rate(&self, wanted: &[u32]) -> Option<u32> {
        let offered = |r: &u32| self.rate_ranges.iter().any(|(min, max)| (min..=max).contains(&r));
        wanted.iter().copied().find(offered).or_else(|| self.rate_ranges.iter().map(|(min, _)| *min).min())
    }
}

/// Whether a sound server may stand behind the device `id` of `host` (cpal's names): an ALSA
/// device that names no card, such as `default` and `pipewire`.
fn behind_server(host: &str, id: &str) -> bool {
    host == "ALSA" && !id.contains("CARD=")
}

/// The shortest buffer a stream runs with behind a sound server at `rate`: 64 frames at 48 kHz.
/// PipeWire's ALSA plugin takes any size, but wakes its client only once that much is free (or
/// recorded), while cpal's stream holds two buffers and moves one at a time. With a shorter one
/// the output fills its first buffer and waits forever, and the input loses part of what it
/// records (half of it at 32 frames), neither with an error (measured with PipeWire 1.6.12).
fn server_buffer(rate: u32) -> u32 {
    u32::try_from((u64::from(rate) * 64).div_ceil(48_000)).unwrap_or(u32::MAX)
}

/// The buffer that runs on the device `id` of `host` at `rate` when `want` is chosen: `want`, or
/// the next power of two that is long enough for a sound server.
fn running_size(host: &str, id: &str, want: u32, rate: u32) -> u32 {
    let least = server_buffer(rate);
    if behind_server(host, id) && want < least { least.next_power_of_two() } else { want }
}

/// The buffer to ask `device` for when `want` is chosen at `rate` ([`running_size`]).
pub(crate) fn runnable_buffer(device: &cpal::Device, want: Option<u32>, rate: u32) -> Option<u32> {
    let (want, id) = (want?, device.id().ok());
    let size = id.map_or(want, |id| running_size(id.host().name(), id.id(), want, rate));
    if size != want {
        log::warn!("a buffer of {want} samples is too short for the sound server at {rate} Hz; using {size}");
    }
    Some(size)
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

/// Whether the id of `d` stands for one interface: not that of a Core Audio aggregate device, which can take its input
/// from one and its output from another, nor an ALSA device that doesn't name its card (set up by hand, it can do so too).
pub(crate) fn one_device(d: &cpal::Device) -> bool {
    use cpal::traits::DeviceTrait;
    let kind = d.description().map(|about| about.interface_type()).ok();
    d.id().is_ok_and(|id| names_one_interface(id.host().name(), id.id(), kind))
}

fn names_one_interface(host: &str, id: &str, kind: Option<cpal::InterfaceType>) -> bool {
    kind != Some(cpal::InterfaceType::Aggregate) && (host != "ALSA" || id.contains("CARD="))
}

/// Whether an output and an input, each a name and an id, are known to run on one clock: one
/// device both ways, or the two sides of one ALSA card or of one Windows interface (its sides have
/// ids of their own, and are named "Speakers (Interface)" and "Microphone (Interface)"; Windows
/// numbers a second interface of that name). `false` also where that can't be told: ALSA's own
/// "default" and the sound servers can be another card each way.
pub(crate) fn one_clock(output: (&str, &str), input: (&str, &str)) -> bool {
    /// What a side belongs to.
    fn interface<'a>((name, id): (&'a str, &'a str)) -> Option<&'a str> {
        // Only Windows' own endpoint ids have this.
        if id.contains("{0.0.") {
            return name.split_once(" (")?.1.strip_suffix(')').filter(|interface| !interface.is_empty());
        }
        id.split_once("CARD=").map(|(_, card)| card.split(',').next().unwrap_or(card))
    }
    match (interface(output), interface(input)) {
        (Some(output), Some(input)) => output == input,
        (None, None) => {
            let name = output.1.rsplit(':').next().unwrap_or_default();
            output.1 == input.1 && !matches!(name, "" | "default" | "sysdefault" | "pipewire" | "pulse")
        }
        _ => false,
    }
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
    let rate_ranges = ranges.iter().map(|c| (c.min_sample_rate(), c.max_sample_rate())).collect();
    let (mut buffer_min, mut buffer_max) = (None::<u32>, None::<u32>);
    for c in &ranges {
        if let cpal::SupportedBufferSize::Range { min, max } = c.buffer_size() {
            buffer_min = Some(buffer_min.map_or(*min, |m| m.min(*min)));
            buffer_max = Some(buffer_max.map_or(*max, |m| m.max(*max)));
        }
    }
    let Ident { name, id } = ident.clone();
    let server = d.id().is_ok_and(|id| behind_server(id.host().name(), id.id()));
    Some(DeviceInfo { is_default, name, id, max_channels, sample_rates, rate_ranges, buffer_min, buffer_max, server })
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
    kind_lost(e.kind(), cfg!(any(target_os = "ios", target_os = "android")))
}

fn kind_lost(kind: cpal::ErrorKind, mobile: bool) -> bool {
    // ErrorKind is non-exhaustive; an equality test avoids a wildcard match arm.
    kind == cpal::ErrorKind::DeviceNotAvailable || (!mobile && kind == cpal::ErrorKind::StreamInvalidated)
}

/// The device's configuration at `sample_rate` in the best sample format these streams convert.
/// cpal 0.18 ranks `I24` (and `F64`) above `I16` when it picks a default configuration, so a
/// default alone can name a format the callbacks do not decode; this looks for the same rate in a
/// format [`FORMATS`] holds. The exact channel count is preferred; when the device offers none in
/// a usable format at that rate (for example only an 8-channel F32 stream), the fallback takes the
/// best usable format first, then the closest channel count (more channels break the tie). Both
/// callbacks fold or copy channels, so a wider or narrower device stream is better than falling
/// back to the silent clock. Callers pass a requested count of at least 2 for output; input may
/// ask for mono.
pub(crate) fn supported_format_config(
    configs: &[cpal::SupportedStreamConfigRange],
    sample_rate: u32,
    channels: u16,
) -> Option<cpal::SupportedStreamConfig> {
    let usable = || configs.iter().filter(|c| c.contains_rate(sample_rate)).filter_map(|c| format_rank(c.sample_format()).map(|rank| (rank, c)));
    // Exact count first; otherwise the best format, then the nearest count (more channels break the tie).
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

/// The device to open when `want` names one (`found` is it, when it is there): it, or with no
/// name the default. A missing named device falls back to the default in shared mode, as it
/// always has; in exclusive mode it does not. Exclusive mode takes a device away from every
/// other application, so it opens only a device the user chose. Rather than
/// taking another device, the error names the chosen one and how to get it back, so the user
/// decides whether to reconnect it or choose another.
#[cfg(any(windows, test))]
pub(crate) fn choose<D>(want: Option<&str>, found: Option<D>, exclusive: bool, default: impl FnOnce() -> Option<D>) -> Result<Option<D>, String> {
    match (want, found) {
        (_, Some(d)) => Ok(Some(d)),
        (Some(want), None) if exclusive => Err(format!(
            "“{want}” is not available. In Exclusive mode only the chosen device opens: connect it, then use Reconnect audio device in Setup › Playback Engine, or choose another device."
        )),
        (Some(want), None) => {
            log::warn!("audio device `{want}` is not available; using the default");
            Ok(default())
        }
        (None, None) => Ok(default()),
    }
}

/// The named output (or input) device of `host` for exclusive mode, else the default when no name
/// is given; a missing named device returns an error instead of falling back to the default.
#[cfg(windows)]
pub(crate) fn exclusive_device(host: &cpal::Host, name: Option<&str>, output: bool) -> Result<Option<cpal::Device>, String> {
    let found = chosen_device(host, name, output);
    choose(name, found, true, || own_default(host, output))
}

/// The output (or input) device of `host` that the saved `name` means ([`find_saved`]), when it is there.
pub(crate) fn chosen_device(host: &cpal::Host, name: Option<&str>, output: bool) -> Option<cpal::Device> {
    let want = name?;
    let own = own_default(host, output);
    if own.as_ref().and_then(device_name).as_deref() == Some(want) {
        return own;
    }
    let devices = if output { host.output_devices().ok() } else { host.input_devices().ok() };
    devices.and_then(|list| find_saved(want, list, ident))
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

/// The candidates in the order to try them, whether no device was chosen (the system default is
/// wanted, with fallbacks), and how many candidates at the front are not fallbacks: 1 for the
/// chosen device or the default, 0 when the host has no default (every candidate is then a
/// fallback, whatever its place in the list). A `chosen` device is the only candidate (the default
/// and the fallbacks are never looked up). Otherwise the default comes first, then the fallbacks,
/// which are listed only once the caller gets past the default, so a working default costs no
/// extra enumeration.
pub(crate) fn lazy_candidates<D: Clone>(
    chosen: Option<D>,
    default: impl FnOnce() -> Option<D>,
    fallbacks: impl FnOnce(Option<&D>) -> Vec<D>,
) -> (impl Iterator<Item = D>, bool, usize) {
    let is_default = chosen.is_none();
    let first = if is_default { default() } else { chosen };
    let expected = usize::from(first.is_some());
    let tried = first.clone();
    let rest = std::iter::once_with(move || if is_default { fallbacks(tried.as_ref()) } else { Vec::new() }).flatten();
    (first.into_iter().chain(rest), is_default, expected)
}

/// The device name `cfg` chooses for output, or for input when `output` is false.
pub(crate) fn choice(cfg: &AudioConfig, output: bool) -> Option<&str> {
    if output { cfg.output.as_deref() } else { cfg.input.as_deref() }
}

/// The output (or input) devices to try for `cfg`, in order, whether the system default is what
/// is wanted (no device of `cfg` is there) and how many candidates at the front are not fallbacks
/// ([`lazy_candidates`]): the device `cfg` names when the host has it, else the default then, on
/// ALSA, the fallbacks [`fallback_devices`] picks.
pub(crate) fn candidates(cfg: &AudioConfig, output: bool) -> (impl Iterator<Item = cpal::Device>, bool, usize) {
    let host = host(cfg);
    let name = choice(cfg, output);
    let chosen = chosen_device(&host, name, output);
    let default = if chosen.is_none() {
        if let Some(want) = name {
            log::warn!("audio device `{want}` is not available; using the default");
        }
        default_device(&host, output)
    } else {
        None
    };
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
    /// The open stream runs at another size: the host rounded a fixed size to one the hardware
    /// supports, or the chosen one was too short to run ([`runnable_buffer`]).
    Rounded { want: u32, running: u32 },
    /// The chosen size was too short to run, so the stream was opened with `used`; it does not
    /// report the size it runs at.
    Raised { want: u32, used: u32 },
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
            BufferNote::Raised { want, used } => format!("The device was opened with {used} samples, not {want}."),
        }
    }
}

/// The note for a chosen buffer (`want`) the device did not take (`used`, `None` for its
/// default), was opened with another size for, or took but runs at another size, given the range
/// its driver reports and the size the open stream runs at.
pub fn buffer_note(want: Option<u32>, used: Option<u32>, range: Option<(u32, u32)>, running: Option<u32>) -> Option<BufferNote> {
    let want = want?;
    if running == Some(want) {
        return None;
    }
    if let Some(used) = used {
        return match running {
            Some(running) => Some(BufferNote::Rounded { want, running }),
            None => (used != want).then_some(BufferNote::Raised { want, used }),
        };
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
            wasapi_mode: WasapiMode::Exclusive,
        };
        let s = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<AudioConfig>(&s).unwrap(), c);
        assert_eq!(serde_json::from_str::<AudioConfig>("{}").unwrap(), AudioConfig::default());
        let saved_before = r#"{"system":"WASAPI","output":"Speakers","input":null,"sample_rate":48000,"buffer_size":256}"#;
        assert_eq!(
            serde_json::from_str::<AudioConfig>(saved_before).unwrap().wasapi_mode,
            WasapiMode::Shared,
            "settings saved before the mode existed stay Shared"
        );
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
    /// cpal's iOS backend raises `StreamInvalidated` for audio-session route changes the app
    /// causes itself (category change, override, route configuration) while the stream keeps
    /// running; on mobile only a missing device stops the stream.
    #[test]
    fn mobile_keeps_streams_through_invalidation_notices() {
        assert!(kind_lost(cpal::ErrorKind::DeviceNotAvailable, true));
        assert!(!kind_lost(cpal::ErrorKind::StreamInvalidated, true));
        assert!(kind_lost(cpal::ErrorKind::StreamInvalidated, false));
    }

    #[test]
    fn only_a_dead_stream_is_reported() {
        let error = |kind| cpal::Error::with_message(kind, "test");
        let mobile = cfg!(any(target_os = "ios", target_os = "android"));
        assert!(stream_lost(&error(cpal::ErrorKind::DeviceNotAvailable)));
        // The desktop rule (rebuild required) does not hold on mobile, where the
        // same kind also reports app-caused route changes the stream survives.
        assert_eq!(stream_lost(&error(cpal::ErrorKind::StreamInvalidated)), !mobile, "the stream must be rebuilt on desktop");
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
            rate_ranges: vec![],
            buffer_min: Some(64),
            buffer_max: Some(1024),
            server: false,
        };
        assert_eq!(d.buffer_sizes(48_000), [64, 128, 256, 512, 1024]);
        let open = DeviceInfo { buffer_min: None, buffer_max: None, ..d };
        assert_eq!(open.buffer_sizes(48_000).len(), STANDARD_BUFFERS.len());
    }

    /// Measured with PipeWire 1.6.12 (rate, buffer, whether a stream runs): the output of one that
    /// does not stops after its first callback, so playback stood still at 96 kHz with 64 samples.
    #[test]
    fn a_buffer_too_short_for_the_sound_server_is_neither_offered_nor_opened() {
        let measured = [
            (44_100, 32, false),
            (44_100, 64, true),
            (48_000, 32, false),
            (48_000, 64, true),
            (88_200, 64, false),
            (88_200, 128, true),
            (96_000, 64, false),
            (96_000, 128, true),
            (192_000, 128, false),
            (192_000, 256, true),
        ];
        let server = DeviceInfo {
            name: "x".into(),
            id: String::new(),
            is_default: true,
            max_channels: 2,
            sample_rates: vec![],
            rate_ranges: vec![],
            buffer_min: Some(1),
            buffer_max: Some(1 << 20),
            server: true,
        };
        let card = DeviceInfo { server: false, ..server.clone() };
        for (rate, size, runs) in measured {
            assert_eq!(server.buffer_sizes(rate).contains(&size), runs, "{size} at {rate} Hz");
            for id in ["default", "pipewire"] {
                let used = running_size("ALSA", id, size, rate);
                assert_eq!(used == size, runs, "{id}: {size} at {rate} Hz");
                assert!(server.buffer_sizes(rate).contains(&used), "{id}: opens {used} at {rate} Hz");
            }
            // A card's own device, and any other system's, runs with what its driver allows.
            assert!(card.buffer_sizes(rate).contains(&size));
            assert_eq!(running_size("ALSA", "hw:CARD=USB,DEV=0", size, rate), size);
            assert_eq!(running_size("CoreAudio", "default", size, rate), size);
        }
    }

    /// A device without the session's rate opens at another one, and the buffers that run follow it.
    #[test]
    fn the_buffers_offered_follow_the_rate_the_device_opens_at() {
        let device = |rate_ranges: Vec<(u32, u32)>| DeviceInfo {
            name: "x".into(),
            id: String::new(),
            is_default: true,
            max_channels: 2,
            sample_rates: vec![],
            rate_ranges,
            buffer_min: None,
            buffer_max: None,
            server: true,
        };
        let offered = |d: &DeviceInfo, wanted: &[u32]| d.buffer_sizes(d.opening_rate(wanted).unwrap());
        let fixed = device(vec![(48_000, 48_000)]);
        assert_eq!(offered(&fixed, &[192_000]), offered(&fixed, &[48_000]), "192 kHz is not offered, so it does not count");
        let both = device(vec![(48_000, 48_000), (96_000, 96_000)]);
        assert_eq!(both.opening_rate(&[96_000, 48_000]), Some(96_000), "the chosen rate before the session's");
        assert_eq!(both.opening_rate(&[192_000, 96_000]), Some(96_000), "the session's when the chosen one is not offered");
        // `ui.audio_device` takes rates the window does not list.
        assert_eq!(device(vec![(8_000, 96_000)]).opening_rate(&[24_000, 48_000]), Some(24_000));
    }

    #[test]
    fn a_longer_buffer_opened_in_place_of_a_short_one_gets_a_note() {
        let note = buffer_note(Some(64), Some(128), Some((1, 1 << 20)), Some(128)).unwrap();
        assert_eq!(note, BufferNote::Rounded { want: 64, running: 128 });
        let unconfirmed = buffer_note(Some(64), Some(128), None, None);
        assert_eq!(unconfirmed, Some(BufferNote::Raised { want: 64, used: 128 }), "not a size the stream did not report");
    }

    /// `ui.set` changes the choice without reopening a device that is open at its default buffer.
    #[test]
    fn a_device_that_runs_at_the_chosen_size_gets_no_note() {
        assert_eq!(buffer_note(Some(480), None, None, Some(480)), None);
        assert!(buffer_note(Some(256), None, None, Some(480)).is_some(), "another size still gets one");
    }

    /// Exclusive mode is a WASAPI choice: other systems open as before whatever is saved, and
    /// WASAPI opens exclusively only when chosen.
    #[test]
    fn only_wasapi_opens_exclusively_and_only_when_chosen() {
        assert!(exclusive_applies(WasapiMode::Exclusive, "WASAPI"));
        assert!(!exclusive_applies(WasapiMode::Shared, "WASAPI"));
        for host in ["ASIO", "CoreAudio", "ALSA", "JACK", ""] {
            assert!(!exclusive_applies(WasapiMode::Exclusive, host), "{host}");
        }
        assert_eq!(WasapiMode::parse("Exclusive"), Some(WasapiMode::Exclusive));
        assert_eq!(WasapiMode::parse("raw"), None);
    }

    /// A missing chosen device falls back to the default in shared mode only: exclusive mode
    /// never takes a device the user did not choose away from other applications, and says the
    /// chosen one is missing. With no device chosen, the default is the choice in both modes.
    #[test]
    fn exclusive_mode_opens_only_the_chosen_device() {
        let default = || Some("NVIDIA HDA");
        assert_eq!(choose(Some("Model 12"), None, false, default), Ok(Some("NVIDIA HDA")));
        let missing = choose(Some("Model 12"), None::<&str>, true, default).unwrap_err();
        assert!(missing.starts_with("“Model 12” is not available."), "{missing}");
        assert_eq!(choose(Some("Model 12"), Some("Model 12"), true, default), Ok(Some("Model 12")));
        assert_eq!(choose(None, None, true, default), Ok(Some("NVIDIA HDA")), "the default chosen");
    }

    #[test]
    fn unknown_systems_and_devices_fall_back_to_the_defaults() {
        let cfg = AudioConfig { system: Some("No Such System".into()), ..Default::default() };
        assert_eq!(host(&cfg).id(), cpal::default_host().id());
        // No device with this name exists: the default (or none, on a machine without audio).
        let h = cpal::default_host();
        assert!(chosen_device(&h, Some("No Such Device 1234"), true).is_none());
        let fallback = default_device(&h, true).as_ref().and_then(device_name);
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
        let (list, is_default, expected) = lazy_candidates(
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
        assert_eq!(expected, 1);
        assert_eq!(list.collect::<Vec<_>>(), ["USB interface"]);
        assert!(!looked_default.get() && !looked_fallbacks.get());
    }

    /// Without a chosen device: the default first, then the fallbacks, which are only listed when
    /// the caller gets past the default, and are told which device already failed.
    #[test]
    fn the_default_comes_first_and_the_fallbacks_are_listed_lazily() {
        let looked = std::cell::Cell::new(false);
        let (mut list, is_default, expected) = lazy_candidates(
            None,
            || Some("default"),
            |tried: Option<&&str>| {
                looked.set(true);
                assert_eq!(tried, Some(&"default"));
                vec!["pipewire", "sysdefault:CARD=PCH"]
            },
        );
        assert!(is_default);
        assert_eq!(expected, 1);
        assert_eq!(list.next(), Some("default"));
        assert!(!looked.get(), "the fallbacks are listed only after the default");
        assert_eq!(list.collect::<Vec<_>>(), ["pipewire", "sysdefault:CARD=PCH"]);
        // No default at all: only the fallbacks, none of them the expected device.
        let (list, is_default, expected) = lazy_candidates(
            None,
            || None,
            |tried: Option<&&str>| {
                assert_eq!(tried, None);
                vec!["pipewire"]
            },
        );
        assert!(is_default);
        assert_eq!(expected, 0);
        assert_eq!(list.collect::<Vec<_>>(), ["pipewire"]);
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

    /// Low Latency Monitoring leaves an input to the interface only when that interface plays as well.
    #[test]
    fn only_a_device_known_to_be_the_same_shares_a_clock() {
        let ids = |output, input| one_clock(("", output), ("", input));
        assert!(ids("hw:CARD=USB,DEV=0", "hw:CARD=USB,DEV=0"));
        assert!(ids("sysdefault:CARD=USB", "plughw:CARD=USB,DEV=0"));
        assert!(ids("AppleUSBAudioEngine:1", "AppleUSBAudioEngine:1"));
        assert!(!ids("hw:CARD=USB,DEV=0", "hw:CARD=USB2,DEV=0"));
        assert!(!ids("AppleUSBAudioEngine:1", "BuiltInMicrophoneDevice"));
        for unsaid in ["", "default", "pipewire", "pulse"] {
            assert!(!ids(unsaid, unsaid), "{unsaid}");
        }
        let windows = |output, input| one_clock((output, "{0.0.0.00000000}.{a}"), (input, "{0.0.1.00000000}.{b}"));
        assert!(windows("Speakers (Interface (4 in))", "Line In (Interface (4 in))"));
        assert!(!windows("Speakers (Interface)", "Microphone (2- Interface)"));
        assert!(!windows("Speakers (Interface)", "Microphone (Webcam)"));
        assert!(!windows("Speakers", "Speakers"), "no interface is named");
    }

    #[test]
    fn an_id_can_stand_for_several_interfaces() {
        let one = |host, id, kind| names_one_interface(host, id, Some(kind));
        assert!(one("CoreAudio", "AppleUSBAudioEngine:1", cpal::InterfaceType::Usb));
        assert!(!one("CoreAudio", "Desk", cpal::InterfaceType::Aggregate));
        assert!(one("ALSA", "hw:CARD=USB,DEV=0", cpal::InterfaceType::Unknown));
        assert!(!one("ALSA", "desk", cpal::InterfaceType::Unknown));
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
            rate_ranges: vec![],
            buffer_min: None,
            buffer_max: None,
            server: false,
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
