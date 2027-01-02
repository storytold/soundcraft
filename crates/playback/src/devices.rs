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
    /// Further output devices, each with the hardware outputs it plays ([`crate::extra`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_outputs: Vec<crate::extra::ExtraOutput>,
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
    /// The channel counts it offers.
    #[serde(skip)]
    pub channel_counts: Vec<u16>,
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
            id: String::new(),
            is_default: false,
            max_channels: 0,
            channel_counts: Vec::new(),
            sample_rates: Vec::new(),
            rate_ranges: Vec::new(),
            buffer_min: None,
            buffer_max: None,
            server: false,
            name_only: true,
        }
    }

    /// How many outputs open for a main mix of `width` channels where only that many are asked for
    /// (all systems except Core Audio and direct ALSA devices, [`is_direct`]): the most up to `width`, else what the device has.
    pub fn opened_outputs(&self, width: u16) -> u16 {
        self.channel_counts.iter().copied().filter(|n| (2..=width.max(2)).contains(n)).max().unwrap_or(self.max_channels)
    }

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

/// Whether the device `id` (with display `name`) of `host` (cpal's names) is an interface's own outputs with nothing
/// in between that mixes or spreads channels: ALSA's `hw:` devices. Its other devices (`default`, `plughw:`, `dmix:`)
/// take widths the hardware doesn't have and fold or copy the channels. The loopback card isn't one either: it takes
/// any width, and the program that listens at its other end then has to take the same; checking `name` too catches its
/// numbered entry (`hw:CARD=2,DEV=0`).
pub(crate) fn is_direct(host: &str, id: &str, name: &str) -> bool {
    host == "ALSA" && id.split(':').next() == Some("hw") && !id.contains("Loopback") && !name.contains("Loopback")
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

/// The names `device` gives its first `channels` input or output channels ("Analog 1", "ADAT 3"),
/// an empty string for a channel without one. cpal has no API for them; Core Audio names them
/// per channel element, so they are read there. Other audio systems give none.
pub(crate) fn channel_names(device: &cpal::Device, input: bool, channels: usize) -> Vec<String> {
    #[cfg(target_os = "macos")]
    if let Ok(id) = device.id()
        && id.host() == cpal::HostId::CoreAudio
    {
        return soundcraft_au_host::device_channel_names(id.id(), input, channels);
    }
    let _ = (device, input, channels);
    Vec::new()
}

/// `read()` (the names a device of audio system `system()` gives its channels) on Core Audio on
/// macOS only (`os` is a `std::env::consts::OS` value), else none without calling it; off macOS
/// `system` is not called either. Only Core Audio names channels (see [`channel_names`]); on
/// WASAPI, ALSA and the others there is nothing to read: no names, and the selectors' tooltips
/// fall back to "Input" and "Output".
pub(crate) fn names_where_given(os: &str, system: impl FnOnce() -> &'static str, read: impl FnOnce() -> Vec<String>) -> Vec<String> {
    if gives_names(os, system) { read() } else { Vec::new() }
}

/// Whether audio system `system()` on `os` names channels (see [`names_where_given`]).
pub(crate) fn gives_names(os: &str, system: impl FnOnce() -> &'static str) -> bool {
    os == "macos" && system() == "CoreAudio"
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

/// Whether the saved choice `saved` means the open device of this name and id.
#[cfg(any(test, all(windows, feature = "asio")))]
pub(crate) fn saved_as(saved: &str, name: &str, id: &str) -> bool {
    saved == name || saved_with_id(saved, name, id)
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
    let channel_counts: Vec<u16> = ranges.iter().map(cpal::SupportedStreamConfigRange::channels).collect();
    let max_channels = channel_counts.iter().copied().max().unwrap_or(0);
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
    Some(DeviceInfo {
        is_default,
        name,
        id,
        max_channels,
        channel_counts,
        sample_rates,
        rate_ranges,
        buffer_min,
        buffer_max,
        server,
        name_only: false,
    })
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
            let (outputs, inputs) = (listed(&host, true), listed(&host, false));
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
static LISTED: std::sync::Mutex<Listed> = std::sync::Mutex::new(Vec::new());

/// The kept lists: `(system, outputs, inputs)`.
type Listed = Vec<(String, Vec<DeviceInfo>, Vec<DeviceInfo>)>;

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
    store(&mut listed, system, outputs, inputs, held, installed)
}

/// [`remember`] under a `LISTED` guard the caller holds, so that what it read from the list and
/// what it stores are one step.
fn store(
    listed: &mut Listed,
    system: &str,
    outputs: Vec<DeviceInfo>,
    inputs: Vec<DeviceInfo>,
    held: bool,
    installed: Option<&[String]>,
) -> (Vec<DeviceInfo>, Vec<DeviceInfo>) {
    let (outputs, inputs) = match listed.iter().find(|(s, ..)| s == system) {
        Some((_, kept_out, kept_in)) if held => (remembered(kept_out, outputs), remembered(kept_in, inputs)),
        _ => (outputs, inputs),
    };
    listed.retain(|(s, ..)| s != system);
    listed.push((system.to_string(), outputs.clone(), inputs.clone()));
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
/// the default lookup (no device chosen, or the chosen one not found; see [`candidates`]): then it is
/// the default of that direction, whichever driver a listing would have taken for it.
pub(crate) fn keep_opened(device: &cpal::Device, output: bool, from_default: bool) {
    let Some(name) = device.id().ok().map(|id| id.host().name()).filter(|name| lists_only_when_idle(name)) else {
        return;
    };
    let Some(ident) = ident(device) else {
        return;
    };
    let outputs = describe(device, &ident, false, true).into_iter().collect();
    let inputs = describe(device, &ident, false, false).into_iter().collect();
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
    // One guard from reading the default marks to storing the list: a listing in between
    // would otherwise be overwritten with marks from the older one.
    let mut listed = LISTED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, kept_out, kept_in)) = listed.iter().find(|(s, ..)| s == system) {
        for (now, kept) in [(&mut outputs, kept_out), (&mut inputs, kept_in)] {
            for d in now.iter_mut() {
                d.is_default = kept.iter().any(|k| k.name == d.name && k.is_default);
            }
        }
    }
    if let Some(output) = default_of {
        // `remembered` clears the mark on the kept devices this list does not describe.
        for d in if output { &mut outputs } else { &mut inputs } {
            d.is_default = true;
        }
    }
    store(&mut listed, system, outputs, inputs, true, None)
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
/// away, and `StreamInvalidated` explicitly requires the stream to be rebuilt. Neither is left as a
/// dead stream silently logging: a device that went away is reported for the user to reconnect,
/// and an invalidated stream on a present device (see [`stream_reset`]) is reopened by SoundCraft
/// itself, on every audio system. A rerouted default device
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

/// A device as the input-first open compares it (see [`open_in_order`]): the identity the audio
/// system keeps for it, when it is known to stand for one interface. The name is no guide: two
/// devices can share one (a Bluetooth headset on macOS lists its microphone and its speakers as two
/// Core Audio devices of one name).
pub(crate) trait Identified {
    fn identity(&self) -> Option<String>;
}

impl Identified for cpal::Device {
    fn identity(&self) -> Option<String> {
        Some(device_id(self)).filter(|id| !id.is_empty() && one_device(self))
    }
}

/// Whether the audio system `host` calls a device's input and output callbacks one after the
/// other in each device cycle, in the order the streams opened (ASIO, Core Audio). There an input
/// opened before the output on the same device is mixed by the output callback of the same cycle;
/// WASAPI and the others run the two on threads of their own, and the order gains nothing.
pub(crate) fn in_open_order(host: &str) -> bool {
    matches!(host, "ASIO" | "CoreAudio")
}

/// Whether an input `cfg` leaves unchosen (`chosen`: it names one) is the output's own device
/// under audio system `system`, not the system default input: under ASIO only one driver loads at
/// a time, so the input left at Default opens on the driver that plays (`Player::open_input`), and
/// the Playback Engine picker says so. On Core Audio it is the system default input, which can be
/// another device than the output.
pub(crate) fn input_follows_output(system: &str, chosen: bool) -> bool {
    system == "ASIO" && !chosen
}

/// The device `cfg` chooses for output (or input), else the system default when it chooses none;
/// an ASIO input left at Default is the output's device ([`input_follows_output`]). A chosen
/// device that is not there gives `None`: the input does not open first in its place.
pub(crate) fn chosen_or_default(host: &cpal::Host, cfg: &AudioConfig, output: bool) -> Option<cpal::Device> {
    let output = output || input_follows_output(host.id().name(), cfg.input.is_some());
    match choice(cfg, output) {
        Some(name) => chosen_device(host, Some(name), output),
        None => default_device(host, output),
    }
}

/// Whether an input opened first as the system default under audio system `system` is compared
/// with the default of the moment (see [`moved`]): only with no input `chosen`, and only on Core
/// Audio, where the input opens first and the system default input can change; ASIO has no
/// system default, and cpal's ASIO host lists no other driver while one is loaded.
pub(crate) fn checks_default_input(system: &str, chosen: bool) -> bool {
    system == "CoreAudio" && !chosen
}

/// Whether a device opened as the default (id `open`) is no longer the default (`now`). Unknown on
/// either side (an empty id, or no default now) is not a move.
pub(crate) fn moved(open: Option<&str>, now: Option<&str>) -> bool {
    open.zip(now).is_some_and(|(open, now)| !open.is_empty() && !now.is_empty() && open != now)
}

/// Look up the output and the input under audio system `host` and, where the input opens first
/// ([`in_open_order`], and the two are one device by [`Identified::identity`]), open the input:
/// `Some` with the output device to open on and the input that opened, else `None` (nothing was
/// opened; the output opens as it always did, and the input on the first record or monitor).
/// `find` looks up the output (`true`) or the input device. `open_input` gets the output and the
/// input device and opens the input, or gives `None` (the output then still opens on the device
/// found here).
///
/// Before the input opens, `set_rate` gets the output device and brings its driver to the rate
/// about to open; when it tried (`true`), both devices are looked up again. cpal's ASIO host keeps
/// the channel counts and the buffer range it read while listing, at the rate the driver ran at.
/// An RME Fireface UFX on its own ASIO driver offers 30 inputs and outputs and 256 frames at
/// 48 kHz, but 22 and only 512 frames at 96 kHz (Windows 11, its buffer setting at 256): an input
/// opened at 96 kHz on the device listed at 48 kHz asked for the 30 inputs and was refused.
///
/// Both devices are found before either stream opens. On ASIO an open stream keeps its driver
/// loaded, and while one driver is loaded cpal's ASIO host loads no other: its device list ends at
/// the first other driver it comes to (`DriverAlreadyExists`), so a device looked up after the
/// input opened could be missing.
pub(crate) fn open_in_order<D: Identified, I>(
    host: &str,
    find: impl Fn(bool) -> Option<D>,
    set_rate: impl FnOnce(&D) -> bool,
    open_input: impl FnOnce(&D, &D) -> Option<I>,
) -> Option<(D, Option<I>)> {
    if !in_open_order(host) {
        return None;
    }
    let one = |output: &D, input: &D| output.identity().is_some_and(|o| input.identity().is_some_and(|i| i == o));
    let (output, input) = (find(true)?, find(false)?);
    if !one(&output, &input) {
        return None;
    }
    let (output, input) = if set_rate(&output) {
        // Listed again, the two must still be the one device: an input that is another device now
        // (the chosen one went away meanwhile) is not opened first.
        let output = find(true)?;
        let input = find(false).filter(|input| one(&output, input));
        (output, input)
    } else {
        (output, Some(input))
    };
    let opened = input.and_then(|input| open_input(&output, &input));
    Some((output, opened))
}

/// The output device of `host` that the saved `name` means, and no other in its place.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn saved_output(host: &cpal::Host, name: &str) -> Option<cpal::Device> {
    find_saved(name, host.output_devices().ok()?, ident)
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

    impl Identified for &str {
        fn identity(&self) -> Option<String> {
            Some((*self).to_owned())
        }
    }

    /// A device by its identity alone (`None`: none known, or not one interface).
    impl Identified for Option<&str> {
        fn identity(&self) -> Option<String> {
            self.map(str::to_owned)
        }
    }

    /// The input opens first only on ASIO and Core Audio, and only on the output's own device by
    /// identity; nothing opens and the devices are not looked up elsewhere.
    #[test]
    fn the_input_opens_first_only_on_the_output_device() {
        // (audio system, output, input, opens first?)
        let cases = [
            ("CoreAudio", "RMEUSBDevice-200-23693403", "RMEUSBDevice-200-23693403", true),
            ("ASIO", "ASIO4ALL v2", "ASIO4ALL v2", true),
            // Built-in speakers out, an interface in: two devices gain nothing from the order.
            ("CoreAudio", "BuiltInSpeakerDevice", "RMEUSBDevice-200-23693403", false),
            ("WASAPI", "same", "same", false),
            ("ALSA", "hw:CARD=UFX", "hw:CARD=UFX", false),
        ];
        for (host, output, input, first) in cases {
            let looked = std::cell::Cell::new(false);
            let find = |o: bool| {
                looked.set(true);
                Some(if o { output } else { input })
            };
            let got = open_in_order(host, find, |_| false, |_: &&str, i: &&str| Some(*i));
            assert_eq!(got.as_ref().is_some_and(|(_, input)| input.is_some()), first, "{host}: {output} / {input}");
            assert_eq!(looked.get(), in_open_order(host), "{host}: devices looked up where the order does not apply");
        }
        // An unknown identity (an aggregate device, or none given) is not taken for one device.
        assert!(open_in_order("CoreAudio", |_| Some(None::<&str>), |_| false, |_, _| Some(())).is_none());
    }

    /// A Bluetooth headset on macOS lists its microphone and its speakers as two Core Audio devices
    /// that share one name, with identities of their own: its microphone does not open at launch
    /// (opening it switches the headset to its call mode, which lowers the playback quality too).
    #[test]
    fn a_headset_listed_as_two_devices_of_one_name_does_not_open_its_input_first() {
        struct Device {
            name: &'static str,
            uid: &'static str,
        }
        impl Identified for Device {
            fn identity(&self) -> Option<String> {
                Some(self.uid.to_owned())
            }
        }
        let headset = |output: bool| Device { name: "Headset", uid: if output { "00-11-22-33-44-55:output" } else { "00-11-22-33-44-55:input" } };
        assert_eq!(headset(true).name, headset(false).name, "the two share a name");
        let opened = std::cell::Cell::new(false);
        let got = open_in_order(
            "CoreAudio",
            |o| Some(headset(o)),
            |_| false,
            |_, _| {
                opened.set(true);
                Some(())
            },
        );
        assert!(got.is_none() && !opened.get(), "the headset's microphone opened at launch");
    }

    #[test]
    fn the_output_opens_on_the_device_found_before_the_input_opened() {
        // An open stream keeps its ASIO driver loaded, and cpal's ASIO host stops listing devices
        // at the first other driver while one is loaded: here nothing is found once the input is open.
        let held = std::cell::Cell::new(false);
        let found_while_held = std::cell::Cell::new(false);
        let find = |_output: bool| {
            found_while_held.set(found_while_held.get() || held.get());
            (!held.get()).then_some("ASIO4ALL v2")
        };
        let open_input = |_: &&'static str, d: &&'static str| {
            held.set(true);
            Some(*d)
        };
        let (output, input) = open_in_order("ASIO", find, |_| false, open_input).expect("one device");
        assert_eq!((output, input), ("ASIO4ALL v2", Some("ASIO4ALL v2")));
        assert!(!found_while_held.get(), "no device was looked up while the input held the driver");
    }

    /// A fake ASIO driver like the RME Fireface UFX on its own driver (Windows 11, its buffer
    /// setting at 256): 30 inputs and only 256 frames at 44.1 and 48 kHz, 22 and only 512 frames
    /// at 96 kHz. A device listed from it keeps what the driver offered then, as cpal's ASIO host
    /// does; a stream sets the driver's rate first and is then refused channels it no longer offers.
    struct RateBoundDriver {
        rate: std::cell::Cell<u32>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Listed {
        rate: u32,
        ins: u16,
        buffer: u32,
    }

    impl Identified for Listed {
        fn identity(&self) -> Option<String> {
            Some("ASIO Fireface USB".to_owned())
        }
    }

    impl RateBoundDriver {
        fn offers(rate: u32) -> (u16, u32) {
            if rate > 48_000 { (22, 512) } else { (30, 256) }
        }

        fn list(&self) -> Listed {
            let rate = self.rate.get();
            let (ins, buffer) = Self::offers(rate);
            Listed { rate, ins, buffer }
        }

        /// An input at `rate` asking for every input the listing found, at its one buffer size.
        fn open_input(&self, listed: &Listed, rate: u32) -> Option<(u16, u32)> {
            self.rate.set(rate);
            let (ins, buffer) = Self::offers(rate);
            (listed.ins <= ins && listed.buffer == buffer).then_some((listed.ins, buffer))
        }
    }

    /// Measured on Windows 11 (RME native ASIO): Apply at 96 kHz from 48 kHz opened the input
    /// first on the device listed at 48 kHz, asking for its 30 inputs: "input parameter invalid".
    /// The driver is brought to the new rate and the device listed again first, so the input opens
    /// at every step of a rate cycle with what the driver offers at that rate.
    #[test]
    fn after_a_rate_change_the_input_opens_with_what_the_driver_offers_at_the_new_rate() {
        let open_at = |driver: &RateBoundDriver, rate: u32, set: bool| {
            let settle = |d: &Listed| {
                let differs = set && d.rate != rate;
                if differs {
                    driver.rate.set(rate);
                }
                differs
            };
            open_in_order("ASIO", |_| Some(driver.list()), settle, |_, d: &Listed| driver.open_input(d, rate)).and_then(|(_, input)| input)
        };
        let driver = RateBoundDriver { rate: std::cell::Cell::new(48_000) };
        for rate in [48_000, 96_000, 44_100, 48_000] {
            assert_eq!(open_at(&driver, rate, true), Some(RateBoundDriver::offers(rate)), "{rate} Hz");
        }
        let driver = RateBoundDriver { rate: std::cell::Cell::new(48_000) };
        assert_eq!(open_at(&driver, 96_000, false), None, "without setting the rate first: 30 inputs asked of a driver that offers 22");
    }

    /// Listed again after the rate was set, the input is another device (the chosen one went away
    /// in between and the lookup fell back): it is not opened first; the output still opens on
    /// the device found.
    #[test]
    fn an_input_that_is_another_device_when_listed_again_is_not_opened_first() {
        let finds = std::cell::Cell::new(0);
        let find = |output: bool| {
            finds.set(finds.get() + 1);
            Some(if output || finds.get() <= 2 { "ASIO Fireface USB" } else { "ASIO4ALL v2" })
        };
        let got = open_in_order("ASIO", find, |_| true, |_, d: &&str| Some(*d));
        assert_eq!(got, Some(("ASIO Fireface USB", None)));
    }

    /// An ASIO input left at Default is the output's driver, as the picker says, not the host's
    /// default input, which can be another installed driver; on Core Audio it is the system
    /// default input.
    #[test]
    fn an_unchosen_asio_input_is_the_outputs_device() {
        assert!(input_follows_output("ASIO", false));
        assert!(!input_follows_output("ASIO", true), "an input chosen by name is looked up by name");
        assert!(!input_follows_output("CoreAudio", false), "Core Audio has its own default input");
        assert!(!input_follows_output("WASAPI", false));
    }

    /// The default input moved only when both identities are known and differ, and is asked only
    /// on Core Audio with no input chosen.
    #[test]
    fn the_default_input_moved_only_to_another_known_device() {
        assert!(checks_default_input("CoreAudio", false));
        assert!(!checks_default_input("CoreAudio", true), "an input chosen by name is not the default");
        assert!(!checks_default_input("ASIO", false), "ASIO has no system default input");
        assert!(!checks_default_input("WASAPI", false), "the input does not open first there");
        assert!(moved(Some("BuiltInMicrophoneDevice"), Some("RMEUSBDevice-200-23693403")));
        assert!(!moved(Some("RMEUSBDevice-200-23693403"), Some("RMEUSBDevice-200-23693403")), "still the default");
        assert!(!moved(Some(""), Some("BuiltInMicrophoneDevice")), "the open input's identity is unknown");
        assert!(!moved(Some("BuiltInMicrophoneDevice"), None), "no default input now: the open one stays");
    }

    /// Channel names exist only on Core Audio on macOS, so elsewhere (WASAPI, ALSA, ...) the
    /// device is not listed or probed to read none, on every hover of an input selector. The OS is
    /// passed as a value, so every case runs wherever the tests run.
    #[test]
    fn channel_names_are_read_only_where_the_system_gives_them() {
        let names = |os: &str, system: &'static str| {
            let (asked, read) = (std::cell::Cell::new(false), std::cell::Cell::new(false));
            let names = names_where_given(
                os,
                || {
                    asked.set(true);
                    system
                },
                || {
                    read.set(true);
                    vec!["Analog 1".to_owned()]
                },
            );
            (names.is_empty(), asked.get(), read.get())
        };
        // Core Audio on macOS reads the device's names.
        assert_eq!(names("macos", "CoreAudio"), (false, true, true));
        // Another system on macOS: the system is asked, the device is not read.
        for system in ["JACK", ""] {
            assert_eq!(names("macos", system), (true, true, false), "macos, {system}");
        }
        // Off macOS neither the system nor the device is asked, whatever the system.
        for os in ["windows", "linux", "freebsd"] {
            for system in ["WASAPI", "ASIO", "ALSA", "JACK", "CoreAudio"] {
                assert_eq!(names(os, system), (true, false, false), "{os}, {system}");
            }
        }
    }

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
            extra_outputs: vec![crate::extra::ExtraOutput { device: "Line 3-4".into(), first: 2, channels: 2 }],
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
            id: String::new(),
            is_default: true,
            max_channels: 2,
            channel_counts: vec![2],
            sample_rates: vec![48_000],
            rate_ranges: vec![],
            buffer_min: Some(64),
            buffer_max: Some(1024),
            server: false,
            name_only: false,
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
            channel_counts: vec![2],
            sample_rates: vec![],
            rate_ranges: vec![],
            buffer_min: Some(1),
            buffer_max: Some(1 << 20),
            server: true,
            name_only: false,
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
            channel_counts: vec![2],
            sample_rates: vec![],
            rate_ranges,
            buffer_min: None,
            buffer_max: None,
            server: true,
            name_only: false,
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

    /// A take from the interface that also plays is left as it came, and Low Latency Monitoring leaves its input
    /// to it; one from a device that may have a clock of its own is kept in time and played here.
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

    /// Under ASIO a device's id is its driver's name (cpal's ASIO `Device::id`), and an input opened on the open output's
    /// driver has that id too: it is the interface that plays, so Low Latency Monitoring can leave
    /// its monitored inputs to it. Another driver's input is not.
    #[test]
    fn an_input_on_the_open_asio_driver_is_the_interface_that_plays() {
        for driver in ["ASIO4ALL v2", "Model Mixer ASIO", "ASIO Fireface USB"] {
            assert!(names_one_interface("ASIO", driver, Some(cpal::InterfaceType::Unknown)), "{driver}");
            assert!(one_clock((driver, driver), (driver, driver)), "{driver}");
        }
        assert!(!one_clock(("ASIO4ALL v2", "ASIO4ALL v2"), ("Model Mixer ASIO", "Model Mixer ASIO")));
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
            channel_counts: vec![2],
            sample_rates: vec![48_000],
            rate_ranges: vec![],
            buffer_min: None,
            buffer_max: None,
            server: false,
            name_only: false,
        }
    }

    /// A device as a listing describes it, for the tests of systems that list only while idle.
    fn listed(name: &str, max_channels: u16) -> DeviceInfo {
        DeviceInfo {
            name: name.into(),
            id: name.into(),
            is_default: name == "A",
            max_channels,
            channel_counts: vec![max_channels],
            sample_rates: vec![48_000],
            rate_ranges: vec![(48_000, 48_000)],
            buffer_min: Some(64),
            buffer_max: Some(1024),
            server: false,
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
