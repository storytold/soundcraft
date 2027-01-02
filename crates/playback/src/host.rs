//! Audio host (driver API) selection.
//!
//! Every platform has a built-in host (CoreAudio, WASAPI, ALSA, PulseAudio on FreeBSD, WebAudio);
//! cargo features add the others: `jack` and `pipewire` on Linux, `asio` and `jack` on Windows,
//! `jack` on macOS.
//! Without a preference the first host that has a default device wins. On Linux the order is
//! PipeWire, JACK, ALSA: the sound server the desktop runs is preferred over the raw device it
//! holds, and a running JACK server usually owns the interface exclusively. On macOS and Windows
//! the system host (CoreAudio, WASAPI) comes first: ASIO and JACK are used when chosen, or when
//! the system host has no default device.
//!
//! The preference is [`force_host`] (the command line's `--audio-host`) and then
//! [`AudioConfig::system`] (the Playback Engine dialog); it holds for both the output
//! ([`crate::Player`]) and the input ([`crate::record::Recorder`]). A preferred host that cannot
//! be opened is not an error: the automatic order is used and a warning is logged.

use crate::AudioConfig;
use std::sync::{Mutex, PoisonError};

#[cfg(all(feature = "jack", not(target_arch = "wasm32")))]
mod jack_ports;

/// A host that wins over the configured one for this run (`--audio-host`).
static FORCED: Mutex<Option<String>> = Mutex::new(None);

/// Prefix of the device ids that name a group of JACK ports (the rest is the JACK client name).
/// JACK has no devices: such a "device" is wired after the stream opens ([`wire_stream`]).
pub(crate) const JACK_PORTS: &str = "jack-ports:";

/// Use this host for the rest of the run, whatever the [`AudioConfig`] says (the command line's
/// `--audio-host`); `None`, an empty id or `auto` lifts it.
pub fn force_host(id: Option<&str>) {
    *FORCED.lock().unwrap_or_else(PoisonError::into_inner) = id.and_then(host_key);
}

fn forced() -> Option<String> {
    FORCED.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The host id [`force_host`] set for this run, if any: what wins over the chosen system when
/// streams open, for a settings window to show the devices of (see
/// [`crate::devices::effective_system`]).
pub fn forced_host() -> Option<String> {
    forced()
}

/// A host id as the user may write it (`"ALSA"`, `" pipewire "`), in the form cpal's ids have.
/// `None` for no choice (empty, `auto`). Host names differ from their ids only in case, so a
/// name remembered by an older version reads as its id.
pub(crate) fn host_key(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_lowercase();
    (!s.is_empty() && s != "auto").then_some(s)
}

/// cpal's names of the systems a device id can start with. cpal itself knows only the ones it was
/// built with, and the settings may come from a build with more.
const SYSTEMS: [&str; 8] = ["ALSA", "PipeWire", "JACK", "PulseAudio", "CoreAudio", "WASAPI", "ASIO", "AAudio"];

/// The name of the system the device id `device` belongs to; `None` for a device name.
fn system_name(device: &str) -> Option<&'static str> {
    if device.starts_with(JACK_PORTS) {
        return Some("JACK");
    }
    let (system, _) = device.split_once(':')?;
    SYSTEMS.into_iter().find(|name| name.eq_ignore_ascii_case(system)).or_else(|| system.parse::<cpal::HostId>().ok().map(|id| id.name()))
}

/// The system the device id `device` belongs to, as a host id; `None` for a device name.
pub(crate) fn system_of(device: &str) -> Option<String> {
    system_name(device).map(str::to_ascii_lowercase)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Output,
    Input,
}

impl Direction {
    pub(crate) fn of(output: bool) -> Direction {
        if output { Direction::Output } else { Direction::Input }
    }
}

/// A device as a host lists it, tidied (see [`tidy`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Listed {
    /// What [`AudioConfig::output`] and [`AudioConfig::input`] hold to choose it.
    pub(crate) id: String,
    pub(crate) name: String,
    /// What tells it apart from its neighbours (`"2 ch · USB"`, `"direct · hw:CARD=USB,DEV=0"`);
    /// may be empty.
    pub(crate) detail: String,
    /// Every configuration the device offers; for a JACK port group the one the server runs at.
    pub(crate) ranges: Vec<cpal::SupportedStreamConfigRange>,
    /// See [`crate::devices::DeviceInfo::offered`].
    pub(crate) offered: bool,
    /// See [`crate::devices::DeviceInfo::known_as`].
    pub(crate) known_as: Vec<crate::devices::Ident>,
}

/// The hosts this build can open on this machine, in the automatic order.
pub(crate) fn host_ids() -> Vec<cpal::HostId> {
    let mut ids: Vec<cpal::HostId> = cpal::available_hosts().into_iter().filter(|id| usable(*id)).collect();
    ids.sort_by_key(|id| rank(&id.to_string()));
    ids
}

/// Place of a host in the automatic order (lower first). The system's own host leads everywhere;
/// ASIO and, off Linux, JACK are for people who ask for them: ASIO takes the interface away from
/// other applications and JACK needs a server the user started.
fn rank(id: &str) -> u8 {
    rank_on(id, cfg!(any(target_os = "linux", target_os = "dragonfly", target_os = "freebsd", target_os = "netbsd")))
}

/// [`rank`], on a platform where a JACK server is (`jack_owns_device`) or is not the usual owner
/// of the audio interface.
fn rank_on(id: &str, jack_owns_device: bool) -> u8 {
    match id {
        "pipewire" | "coreaudio" | "wasapi" | "webaudio" => 0,
        "pulseaudio" => 1,
        // On Linux and the BSDs a running JACK server usually owns the device ALSA would open.
        "jack" if jack_owns_device => 2,
        "alsa" => 3,
        "asio" => 4,
        "jack" => 5,
        _ => 6,
    }
}

/// False for a host that would panic rather than fail when opened.
fn usable(id: cpal::HostId) -> bool {
    // The JACK bindings load libjack at runtime and panic on every call when it is missing, and
    // cpal reports the host as available regardless: ask for the library first.
    #[cfg(all(feature = "jack", not(target_arch = "wasm32")))]
    if id == cpal::HostId::Jack && jack_sys::library().is_err() {
        return false;
    }
    let _ = id;
    true
}

/// The order to try the hosts in. `available` is what this build can open here, in the automatic
/// order (see [`rank`]); the forced host (`--audio-host`) goes first when it is among them, then the
/// configured one (the Playback Engine dialog): a forced JACK without inputs leaves the input where
/// it was chosen. A host that is not available is never tried: with `jack` built in but no libjack,
/// JACK is not in `available`.
fn order(available: &[String], forced: Option<&str>, configured: Option<&str>) -> Vec<String> {
    let mut ids = available.to_vec();
    // A stable sort: the others keep the automatic order.
    ids.sort_by_key(|id| [forced, configured].iter().position(|want| *want == Some(id.as_str())).unwrap_or(2));
    ids
}

/// The first host of `order` that `open` succeeds on (it has a device), with what `open` made.
fn first_open<T>(order: &[String], mut open: impl FnMut(&str) -> Option<T>) -> Option<(&str, T)> {
    order.iter().find_map(|id| open(id).map(|opened| (id.as_str(), opened)))
}

/// The host to open a `direction` stream on: the forced one, else the one `cfg` names, else the
/// automatic order; in each case the first that has a default device for `direction`, or with the
/// automatic order the one with the device chosen by id. `None` when no host has one.
pub(crate) fn pick(cfg: &AudioConfig, direction: Direction) -> Option<cpal::Host> {
    let ids = host_ids();
    let available: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let (forced, configured) = (forced(), cfg.system_for(direction));
    for want in [&forced, &configured].into_iter().flatten() {
        if !available.contains(want) {
            log::warn!("audio host '{want}' is not available here (have: {}); choosing automatically", available.join(", "));
        }
    }
    let order = order(&available, forced.as_deref(), configured.as_deref());
    let chosen = cfg.device_for(direction).filter(|device| system_of(device).is_some());
    let what = match direction {
        Direction::Output => "output",
        Direction::Input => "input",
    };
    let picked = first_open(&order, |want| {
        let id = ids.iter().find(|id| id.to_string() == want)?;
        let host = match cpal::host_from_id(*id) {
            Ok(host) => host,
            Err(e) => {
                log::debug!("audio host {}: {e}", id.name());
                return None;
            }
        };
        // A host the user asked for is taken at its word; one that is only probed must have
        // something to play to.
        let asked_for = [&forced, &configured].into_iter().flatten().any(|asked| asked == want);
        // ASIO loads one driver at a time and lists nothing past it: while the output plays on any
        // but the first, no input is found. Taken at its word, that is an error when the input
        // opens; passed over, another system's microphone would be recorded instead.
        let hidden = asked_for && direction == Direction::Input && want == "asio";
        // Nor must the system of a chosen device that is there: the monitor of an output can be
        // recorded although PipeWire has no microphone.
        let has_chosen = || chosen.is_some_and(|id| system_of(id).as_deref() == Some(want) && listed(&host, direction).iter().any(|d| d.id == id));
        let has_device = hidden || has_default(&host, direction, !asked_for) || (!asked_for && has_chosen());
        if !has_device {
            // Only the host the user asked for is worth a warning; the rest are just probed.
            if asked_for {
                log::warn!("audio host {} has no {what} device (is its server running?); trying the next one", id.name());
            } else {
                log::debug!("audio host {}: no default {what} device", id.name());
            }
        }
        has_device.then_some(host)
    });
    picked.map(|(_, host)| host)
}

/// The name of the audio system a `direction` stream of `cfg` is tried on first (see [`pick`]),
/// asking none of them for a device: for the window, which must not wait for a driver. One without
/// a device gives way to the next when the stream opens.
pub(crate) fn first_tried(cfg: &AudioConfig, direction: Direction) -> Option<&'static str> {
    let ids = host_ids();
    let available: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let order = order(&available, forced().as_deref(), cfg.system_for(direction).as_deref());
    let first = order.first()?;
    ids.iter().find(|id| id.to_string() == *first).map(cpal::HostId::name)
}

/// Whether `host` has a default device for `direction`. `automatic` is for a host nobody asked
/// for (the automatic order, see [`pick`]): PipeWire then also needs a sink to play to, or a source
/// to record. Its defaults are stand-ins that exist as soon as the graph has any audio node, a lone
/// microphone or another application's stream included, and a stream opened on one would play to
/// nothing, or record silence, while ALSA could do better.
pub(crate) fn has_default(host: &cpal::Host, direction: Direction, automatic: bool) -> bool {
    use cpal::traits::HostTrait;
    match direction {
        // cpal always has a JACK input. Without the ports Default connects to it would record
        // silence, so JACK then only counts when it was asked for and has an interface to choose.
        Direction::Input => {
            host.default_input_device().is_some()
                && (default_ports(direction, host).is_none_or(|ports| ports > 0) || (!automatic && !listed(host, direction).is_empty()))
                && (!automatic || host.id().to_string() != "pipewire" || pipewire_source(&pipewire_nodes(host, direction)))
        }
        Direction::Output if host.default_output_device().is_none() => false,
        Direction::Output if !automatic => true,
        Direction::Output => match host.id().to_string().as_str() {
            "pipewire" => pipewire_sink(&pipewire_nodes(host, direction)),
            // cpal connects the stream to the system ports, and succeeds, connected to nothing,
            // when there are none.
            "jack" => default_ports(direction, host).is_none_or(|ports| ports > 0),
            _ => true,
        },
    }
}

/// PipeWire's devices as (id, plays, records). For the input without the nameless ones: those are
/// streams of other applications, and one that records looks like a source otherwise.
fn pipewire_nodes(host: &cpal::Host, direction: Direction) -> Vec<(String, bool, bool)> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let named = |d: &cpal::Device| d.description().is_ok_and(|x| !matches!(x.name().trim(), "" | "unknown"));
    let all = host.devices().into_iter().flatten().filter(|d| direction == Direction::Output || named(d));
    all.filter_map(|d| Some((d.id().ok()?.to_string(), d.supports_output(), d.supports_input()))).collect()
}

/// Whether PipeWire has an input of its own to record, from [`pipewire_nodes`]: a source records
/// only, and recording a sink is a choice to make, not a default.
fn pipewire_source(nodes: &[(String, bool, bool)]) -> bool {
    nodes.iter().any(|(id, plays, records)| *records && !*plays && !pipewire_alias(id))
}

/// Whether PipeWire has something to play to, from [`pipewire_nodes`]. cpal
/// lists what can be played to (a sink, also an internal one, and a duplex node) as a device
/// for both directions, since a sink can be recorded; a source records only and another
/// application's stream plays only. Its stand-ins for the default say nothing.
fn pipewire_sink(nodes: &[(String, bool, bool)]) -> bool {
    nodes.iter().any(|(id, plays, records)| *plays && *records && !pipewire_alias(id))
}

/// On JACK, how many ports a stream of `direction` that nobody wires is connected to: the
/// server's `system:*` ones. `None` on other hosts.
pub(crate) fn default_ports(direction: Direction, host: &cpal::Host) -> Option<u16> {
    #[cfg(all(feature = "jack", not(target_arch = "wasm32")))]
    if host.id() == cpal::HostId::Jack {
        return Some(u16::try_from(jack_ports::default_ports(direction)).unwrap_or(u16::MAX));
    }
    let _ = (direction, host);
    None
}

/// What to call a stream that was opened on `name`. Every JACK stream opens on the same device
/// ("JACK Output"), so there it is the interface it is wired to (`wired`), or, on the default
/// route, whether that has any ports ([`default_ports`]): a stream without them plays to nothing.
pub(crate) fn stream_name(name: String, wired: Option<&str>, default_ports: Option<u16>) -> String {
    match (wired.and_then(|id| id.strip_prefix(JACK_PORTS)), default_ports) {
        (Some(group), _) => tidy_group(group),
        (None, Some(0)) => format!("{name} (not connected)"),
        (None, _) => name,
    }
}

/// The id an open stream's device is listed under: on JACK that of the interface it is wired to
/// (`wired`), since every stream opens on the same device. Empty when the host gives none.
pub(crate) fn stream_id(device: &cpal::Device, wired: Option<&str>) -> String {
    wired.filter(|id| id.starts_with(JACK_PORTS)).map(str::to_string).or_else(|| crate::devices::device_id(device)).unwrap_or_default()
}

/// PipeWire names a group of JACK ports after the device and its profile, often saying the
/// device twice.
fn tidy_group(group: &str) -> String {
    let words: Vec<&str> = group.split_whitespace().collect();
    let mut out: Vec<&str> = Vec::new();
    for w in words {
        if !out.contains(&w) {
            out.push(w);
        }
    }
    if out.is_empty() { group.to_string() } else { out.join(" ") }
}

/// What the chosen input (`device`, after [`interface_id`]) is, when it is certainly not on `host`
/// (its id), where the input is about to open: it is the id of a device of another system (the chosen
/// one is not running, or `--audio-host` names another), or, on JACK, a name no interface has.
/// The host's default input would then record another microphone than the chosen one.
pub(crate) fn input_elsewhere(host: &str, device: Option<&str>) -> Option<String> {
    let device = device?;
    if let Some(group) = device.strip_prefix(JACK_PORTS) {
        return (host != "jack").then(|| format!("“{}” on JACK", tidy_group(group)));
    }
    match system_name(device) {
        // Not the id itself: it is long, and may hold a serial number.
        Some(system) if host == "jack" || !system.eq_ignore_ascii_case(host) => Some(format!("a device of {system}")),
        None if host == "jack" => Some(format!("“{device}”")),
        _ => None,
    }
}

/// True for the ids of the stand-ins cpal's PipeWire host makes for "the system default".
pub(crate) fn pipewire_alias(id: &str) -> bool {
    matches!(id.strip_prefix("pipewire:").unwrap_or(id), "output_default" | "input_default" | "sink_default")
}

/// The devices of `host` for `direction`: the ones worth offering, tidied, and the ones only
/// Default or an old name opens (see [`entry`]). On JACK, which has no devices of its own, the
/// interfaces its physical ports belong to.
pub(crate) fn listed(host: &cpal::Host, direction: Direction) -> Vec<Listed> {
    let mut list = entries(host, direction);
    tell_apart(&mut list);
    list
}

/// Adds the device's own id to the detail of entries that read the same (two interfaces of one
/// model).
fn tell_apart(list: &mut [Listed]) {
    let same = |a: &Listed, b: &Listed| (&a.name, &a.detail) == (&b.name, &b.detail);
    let twins: Vec<bool> = list.iter().map(|a| list.iter().filter(|b| same(a, b)).count() > 1).collect();
    for (entry, _) in list.iter_mut().zip(twins).filter(|(_, twin)| *twin) {
        let device = entry.id.split_once(':').map_or(entry.id.as_str(), |(_, device)| device);
        entry.detail = if entry.detail.is_empty() { device.to_string() } else { format!("{} · {device}", entry.detail) };
    }
}

fn entries(host: &cpal::Host, direction: Direction) -> Vec<Listed> {
    use cpal::traits::{DeviceTrait, HostTrait};
    #[cfg(all(feature = "jack", not(target_arch = "wasm32")))]
    if host.id() == cpal::HostId::Jack {
        return jack_ports::groups(direction);
    }
    let Ok(all) = host.devices() else { return Vec::new() };
    let output = direction == Direction::Output;
    let default = crate::devices::default_device(host, output).and_then(|d| crate::devices::device_id(&d));
    // First, so that its name means it: `sysdefault`, a card, can have the same one.
    let own_default = crate::devices::own_default(host, output);
    // (monitor of an output, entry): real inputs are listed before monitors.
    let mut out: Vec<(bool, Listed)> = Vec::new();
    // cpal does not say which directions that one is for; it was asked for by direction.
    for (d, own) in own_default.into_iter().map(|d| (d, true)).chain(all.map(|d| (d, false))) {
        let fits = own || if output { d.supports_output() } else { d.supports_input() };
        let (Some(id), true) = (crate::devices::device_id(&d), fits) else { continue };
        let ident = crate::devices::ident(&d);
        // Listed twice, by the number and by the id of its card, or the default under another name.
        if let Some((_, listed)) = out.iter_mut().find(|(_, x)| x.id == id) {
            listed.known_as.extend(ident);
            continue;
        }
        let Some(entry) = described(&d, id, ident, direction, default.as_deref()) else { continue };
        out.push(entry);
    }
    out.sort_by_key(|(monitor, _)| *monitor);
    out.into_iter().map(|(_, entry)| entry).collect()
}

/// The entry of the device `d`, known as `id` and by `ident`, in the list of `direction`, and whether
/// it is the monitor of an output. `default`: the id of the default device.
fn described(
    d: &cpal::Device,
    id: String,
    ident: Option<crate::devices::Ident>,
    direction: Direction,
    default: Option<&str>,
) -> Option<(bool, Listed)> {
    use cpal::traits::DeviceTrait;
    let desc = d.description().ok();
    let raw = Raw {
        id: &id,
        name: desc.as_ref().map_or("", |x| x.name()),
        note: desc.as_ref().and_then(|x| x.extended().nth(1)),
        interface: desc
            .as_ref()
            .map(|x| x.interface_type().to_string())
            .filter(|_| desc.as_ref().is_some_and(|x| x.interface_type() != cpal::InterfaceType::Unknown)),
        input_only: desc.as_ref().is_some_and(|x| x.direction() == cpal::DeviceDirection::Input),
    };
    let ((name, mut detail, monitor), offered) = entry(&raw, direction, default == Some(id.as_str()))?;
    // Only now, for the entries that are kept: asking for the configs opens the device.
    let ranges: Vec<cpal::SupportedStreamConfigRange> = match direction {
        Direction::Output => d.supported_output_configs().map(Iterator::collect).unwrap_or_default(),
        Direction::Input => d.supported_input_configs().map(Iterator::collect).unwrap_or_default(),
    };
    // 64 is what ALSA plugins and JACK answer for "anything".
    if let Some(n) = ranges.iter().map(cpal::SupportedStreamConfigRange::channels).max().filter(|n| *n < 64) {
        detail.insert(0, format!("{n} ch"));
    }
    Some((monitor, Listed { id, name, detail: detail.join(" · "), ranges, offered, known_as: ident.into_iter().collect() }))
}

/// The one device `d` as [`listed`] lists it for `direction`; `None` when it does not go that way.
pub(crate) fn listed_device(d: &cpal::Device, direction: Direction) -> Option<Listed> {
    use cpal::traits::DeviceTrait;
    let fits = if direction == Direction::Output { d.supports_output() } else { d.supports_input() };
    let id = crate::devices::device_id(d).filter(|_| fits)?;
    described(d, id, crate::devices::ident(d), direction, None).map(|(_, entry)| entry)
}

/// What a host says about a device, for [`tidy`].
struct Raw<'a> {
    /// `host:device`.
    id: &'a str,
    name: &'a str,
    /// Second description line (ALSA: what the PCM is for).
    note: Option<&'a str>,
    /// USB, Bluetooth, …; `None` when the host does not know.
    interface: Option<String>,
    /// A capture-only device (a source), as opposed to an output that can also be recorded.
    input_only: bool,
}

/// The entry for a device, and whether it is worth offering. One that is not stays, under its own
/// name, when something still opens it: Default (`is_default`), or what was saved before devices
/// had ids, a name that may have ALSA's id added.
fn entry(raw: &Raw, direction: Direction, is_default: bool) -> Option<(Tidied, bool)> {
    if let Some(tidied) = tidy(raw, direction) {
        return Some((tidied, true));
    }
    let name = raw.name.trim();
    let named = !name.is_empty() && name != "unknown";
    let device = raw.id.split_once(':').map_or(raw.id, |(_, device)| device);
    (is_default || named).then(|| ((name.to_string(), vec![device.to_string()], false), false))
}

/// A device's name, its detail parts, and whether it is the monitor of an output.
type Tidied = (String, Vec<String>, bool);

/// The name and detail parts to show for a device, and whether it is the monitor of an output;
/// `None` for entries that only clutter the list: duplicates of "Default", ALSA's channel-layout
/// aliases of the same card, other applications' streams.
fn tidy(raw: &Raw, direction: Direction) -> Option<Tidied> {
    let (host, device) = raw.id.split_once(':').unwrap_or(("", raw.id));
    let mut name = raw.name.trim().to_string();
    let mut detail: Vec<String> = raw.interface.iter().cloned().collect();
    let mut monitor = false;
    match host {
        "pipewire" => {
            // The host's stand-ins for the default are the "Default" entry (a real node may well
            // be called `studio_default`); nameless nodes are other applications' streams.
            if pipewire_alias(device) || name.is_empty() || name == "unknown" {
                return None;
            }
            // PipeWire lets every output be recorded.
            if direction == Direction::Input && !raw.input_only {
                name = format!("Monitor of {name}");
                monitor = true;
            }
        }
        "alsa" => {
            let kind = device.split(':').next().unwrap_or(device);
            match kind {
                // "Default" covers these; the rest are views of a card that `hw` / `plughw` open too.
                "default" | "sysdefault" | "null" | "front" | "rear" | "side" | "center_lfe" | "iec958" | "dmix" | "dsnoop" => return None,
                k if k.starts_with("surround") => return None,
                "hw" => detail.push("direct".into()),
                "plughw" => detail.push("with conversion".into()),
                "hdmi" => detail.push("HDMI".into()),
                _ => detail.extend(raw.note.map(str::to_string)),
            }
            detail.push(device.to_string());
        }
        _ => {}
    }
    if name.is_empty() || name == "unknown" {
        name = device.to_string();
    }
    Some((name, detail, monitor))
}

/// `device` as streams open it: on JACK, the name an interface is listed under becomes its id,
/// since commands may give either and cpal knows neither. Anything else stays as it is.
pub(crate) fn interface_id(direction: Direction, host: &cpal::Host, device: Option<&str>) -> Option<String> {
    #[cfg(all(feature = "jack", not(target_arch = "wasm32")))]
    if host.id() == cpal::HostId::Jack
        && let Some(id) = device.and_then(|name| jack_ports::id_of(direction, name))
    {
        return Some(id);
    }
    let _ = (direction, host);
    device.map(str::to_string)
}

/// `cfg`'s device of `direction` as it is to be kept: a JACK interface given by name by its id. An
/// id is never mistaken for a device of another system when JACK is not running.
pub(crate) fn kept_device(direction: Direction, cfg: &AudioConfig) -> Option<String> {
    let device = cfg.device_for(direction);
    #[cfg(all(feature = "jack", not(target_arch = "wasm32")))]
    if device.is_some_and(|name| system_of(name).is_none())
        && let Some(host) = pick(cfg, direction)
    {
        return interface_id(direction, &host, device);
    }
    device.map(str::to_string)
}

/// Before a stream of `direction` opens on `host`: how many ports the JACK interface `device`
/// names has, which is how many channels the stream should have. A stream with more would leave
/// channels unconnected (a stereo mix on a one-port interface would lose its right side) and one
/// with fewer would leave ports unrecorded. `None` when no JACK interface is chosen, or it is
/// not there now.
pub(crate) fn group_ports(direction: Direction, host: &cpal::Host, device: Option<&str>) -> Option<u16> {
    #[cfg(all(feature = "jack", not(target_arch = "wasm32")))]
    if host.id() == cpal::HostId::Jack
        && let Some(id) = device
    {
        return jack_ports::port_count(direction, id).and_then(|n| u16::try_from(n).ok());
    }
    let _ = (direction, host, device);
    None
}

/// After a stream of `direction` opened on `host`: on JACK, wire it to the interface `device`
/// names (see `jack_ports`), and make sure that a Default input is connected. Elsewhere the
/// stream is already where it belongs, and a Default output may play to nothing. An error means
/// the stream is not on the chosen interface: recording from it would capture another input, or
/// silence, so the caller gives the stream up.
pub(crate) fn wire_stream(direction: Direction, host: &cpal::Host, device: Option<&str>) -> Result<(), String> {
    #[cfg(all(feature = "jack", not(target_arch = "wasm32")))]
    if host.id() == cpal::HostId::Jack {
        return match (device, direction) {
            (Some(id), _) => jack_ports::patch(direction, id),
            (None, Direction::Input) => jack_ports::connect_default_input(),
            (None, Direction::Output) => Ok(()),
        }
        .map_err(|e| format!("JACK: {e}"));
    }
    let _ = (direction, host, device);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    /// `--audio-host` (forced) wins over the Playback Engine dialog (configured), and a host that
    /// cannot be opened here never moves to the front.
    #[test]
    fn the_command_line_wins_over_the_dialog_and_unavailable_hosts_are_skipped() {
        let linux = ids(&["pipewire", "jack", "alsa"]);
        // (available, forced, configured, expected order)
        let cases: &[(&[String], Option<&str>, Option<&str>, &[&str])] = &[
            (&linux, None, None, &["pipewire", "jack", "alsa"]),
            (&linux, None, Some("alsa"), &["alsa", "pipewire", "jack"]),
            (&linux, None, Some("jack"), &["jack", "pipewire", "alsa"]),
            (&linux, Some("alsa"), None, &["alsa", "pipewire", "jack"]),
            (&linux, Some("alsa"), Some("jack"), &["alsa", "jack", "pipewire"]),
            (&linux, Some("jack"), Some("alsa"), &["jack", "alsa", "pipewire"]),
            (&linux, Some("jack"), Some("jack"), &["jack", "pipewire", "alsa"]),
            // Not in this build or not on this machine: the next preference, then the automatic order.
            (&linux, Some("asio"), None, &["pipewire", "jack", "alsa"]),
            (&linux, Some("asio"), Some("alsa"), &["alsa", "pipewire", "jack"]),
            (&linux, None, Some("coreaudio"), &["pipewire", "jack", "alsa"]),
        ];
        for (available, forced, configured, want) in cases {
            assert_eq!(order(available, *forced, *configured), ids(want), "forced {forced:?}, configured {configured:?}");
        }
        // `jack` built in but libjack missing: JACK is not available, so asking for it changes nothing.
        let no_libjack = ids(&["pipewire", "alsa"]);
        assert_eq!(order(&no_libjack, Some("jack"), None), no_libjack);
        assert_eq!(order(&no_libjack, None, Some("jack")), no_libjack);
        assert_eq!(order(&[], Some("jack"), Some("alsa")), ids(&[]));
    }

    #[test]
    fn a_host_without_a_device_gives_way_to_the_next_one() {
        let order = ids(&["jack", "pipewire", "alsa"]);
        // The preferred host's server is not running: the next host with a device.
        assert_eq!(first_open(&order, |id| (id != "jack").then_some(id.len())), Some(("pipewire", 8)));
        assert_eq!(first_open(&order, |id| (id == "alsa").then_some(())), Some(("alsa", ())));
        assert_eq!(first_open(&order, |id| (id == "jack").then_some(())), Some(("jack", ())));
        assert_eq!(first_open(&order, |_| None::<()>), None);
        assert_eq!(first_open(&[], |_| Some(())), None);
    }

    /// PipeWire has a default output as soon as its graph has any audio node. Taken at its word,
    /// a graph with only a microphone stopped the automatic order there, and ALSA was not tried.
    #[test]
    fn automatic_pipewire_output_needs_something_to_play_to() {
        let node = |id: &str, plays, records| (id.to_string(), plays, records);
        // What cpal always lists: its three stand-ins for the default.
        let with = |extra: &[(String, bool, bool)]| {
            let aliases = [
                node("pipewire:sink_default", true, true),
                node("pipewire:input_default", false, true),
                node("pipewire:output_default", true, false),
            ];
            aliases.into_iter().chain(extra.iter().cloned()).collect::<Vec<_>>()
        };
        let microphone = node("pipewire:alsa_input.usb-Mic", false, true);
        let browser = node("pipewire:Firefox", true, false);
        let sink = node("pipewire:alsa_output.usb-X", true, true);
        // Nothing but the stand-ins, only a microphone, or also another application's stream.
        assert!(!pipewire_sink(&with(&[])));
        assert!(!pipewire_sink(&with(std::slice::from_ref(&microphone))));
        assert!(!pipewire_sink(&with(&[microphone.clone(), browser.clone()])));
        // Nor is there an input without a microphone: a sink is recorded only when it is chosen.
        assert!(!pipewire_source(&with(&[browser, sink.clone()])));
        assert!(pipewire_source(&with(&[microphone.clone(), sink.clone()])));
        // A sink (cpal lists it for both directions): PipeWire is taken.
        assert!(pipewire_sink(&with(&[microphone, sink])));
    }

    #[test]
    fn host_choices_are_read_as_ids() {
        assert_eq!(host_key(" PipeWire "), Some("pipewire".into()));
        // What versions before the host ids kept: the host's display name.
        for (name, id) in [("ALSA", "alsa"), ("JACK", "jack"), ("WASAPI", "wasapi"), ("ASIO", "asio"), ("CoreAudio", "coreaudio")] {
            assert_eq!(host_key(name).as_deref(), Some(id));
        }
        for none in ["", "  ", "auto", "AUTO"] {
            assert_eq!(host_key(none), None, "{none:?}");
        }
    }

    /// Every JACK stream was called "JACK Output", so a fallback to the default output looked
    /// like the chosen interface.
    #[test]
    fn a_jack_stream_is_called_after_what_it_is_connected_to() {
        let name = |wired: Option<&str>, ports| stream_name("JACK Output".into(), wired, ports);
        let (wired, default, nothing) = (name(Some("jack-ports:Scarlett 2i2"), None), name(None, Some(2)), name(None, Some(0)));
        assert_eq!(wired, "Scarlett 2i2");
        assert_eq!(default, "JACK Output");
        assert_ne!(nothing, default, "nothing to play to is said");
        // Another host: its device's own name.
        assert_eq!(stream_name("Speakers".into(), None, None), "Speakers");
    }

    /// With the chosen system stopped, or another one forced, the input opened on the default
    /// microphone of the system in use.
    #[test]
    fn a_chosen_input_is_not_replaced_by_another_systems_default() {
        let interface = Some("jack-ports:Scarlett 2i2");
        let host = cpal::ALL_HOSTS.iter().map(ToString::to_string).find(|host| host != "jack").unwrap();
        let device = format!("{host}:x");
        let elsewhere = |host: &str, device| input_elsewhere(host, device).is_some();
        assert!(elsewhere(&host, interface) && !elsewhere("jack", interface));
        assert!(elsewhere("jack", Some(&device)) && elsewhere("another", Some(&device)));
        assert!(!elsewhere(&host, Some(&device)));
        // Saved by a build that has the system: no build has both of these.
        assert!(["alsa:hw:0", "wasapi:mic"].into_iter().all(|id| elsewhere("another", Some(id))));
        // A name: JACK's were looked up already, on other systems the device may be unplugged.
        assert!(elsewhere("jack", Some("Scarlett")) && !elsewhere(&host, Some("Scarlett")));
        assert!(!elsewhere("jack", None) && !elsewhere(&host, None));
    }

    #[test]
    fn forcing_a_host_can_be_lifted() {
        force_host(Some(" Auto "));
        assert_eq!(forced(), None);
    }

    fn raw<'a>(id: &'a str, name: &'a str, note: Option<&'a str>, input_only: bool) -> Raw<'a> {
        Raw { id, name, note, interface: None, input_only }
    }

    #[test]
    fn device_lists_drop_clutter_and_explain_the_rest() {
        use Direction::{Input, Output};
        // PipeWire: defaults and other applications' streams go; outputs are monitors as inputs.
        assert!(tidy(&raw("pipewire:output_default", "default_output", None, false), Output).is_none());
        assert!(tidy(&raw("pipewire:karere", "unknown", None, false), Output).is_none());
        for alias in ["pipewire:output_default", "pipewire:input_default", "pipewire:sink_default"] {
            assert!(pipewire_alias(alias) && tidy(&raw(alias, "x", None, false), Output).is_none(), "{alias}");
        }
        // Only those three: a real sink whose name ends the same way stays.
        let studio = raw("pipewire:studio_default", "Studio", None, false);
        assert_eq!(tidy(&studio, Output), Some(("Studio".into(), vec![], false)));
        let sink = raw("pipewire:alsa_output.usb-X", "Scarlett 2i2", None, false);
        assert_eq!(tidy(&sink, Output), Some(("Scarlett 2i2".into(), vec![], false)));
        assert_eq!(tidy(&sink, Input), Some(("Monitor of Scarlett 2i2".into(), vec![], true)));
        let source = raw("pipewire:alsa_input.usb-X", "Scarlett 2i2", None, true);
        assert_eq!(tidy(&source, Input), Some(("Scarlett 2i2".into(), vec![], false)));
        // ALSA: one direct and one converting entry per card, not eleven aliases.
        for hidden in [
            "alsa:default",
            "alsa:null",
            "alsa:sysdefault:CARD=USB",
            "alsa:front:CARD=USB,DEV=0",
            "alsa:surround51:CARD=USB,DEV=0",
            "alsa:iec958:CARD=USB,DEV=0",
        ] {
            let device = raw(hidden, "Scarlett 2i2 USB, USB Audio", None, false);
            assert!(tidy(&device, Output).is_none(), "{hidden}");
            // Default opens it, or a saved name does: known, but not offered.
            for is_default in [true, false] {
                assert_eq!(entry(&device, Output, is_default).map(|((name, ..), offered)| (name, offered)), Some((device.name.to_string(), false)));
            }
        }
        assert!(entry(&raw("pipewire:karere", "unknown", None, false), Output, false).is_none(), "nothing opens another application's stream");
        let hw = raw("alsa:hw:CARD=0,DEV=0", "Scarlett 2i2 USB, USB Audio", Some("Direct hardware device without any conversions"), false);
        assert_eq!(tidy(&hw, Output), Some(("Scarlett 2i2 USB, USB Audio".into(), vec!["direct".into(), "hw:CARD=0,DEV=0".into()], false)));
        let pw = raw("alsa:pipewire", "PipeWire Sound Server", None, false);
        assert_eq!(tidy(&pw, Output), Some(("PipeWire Sound Server".into(), vec!["pipewire".into()], false)));
        // Other hosts: as they come.
        assert_eq!(tidy(&raw("coreaudio:42", "MacBook Pro Speakers", None, false), Output), Some(("MacBook Pro Speakers".into(), vec![], false)));
    }

    /// Two interfaces of one model have the same name and the same detail.
    #[test]
    fn entries_that_read_the_same_get_their_id_added() {
        let entry = |id: &str, name: &str| Listed { id: id.into(), name: name.into(), detail: "2 ch · USB".into(), ..Default::default() };
        let mut list = [entry("wasapi:{a}", "USB Audio"), entry("wasapi:{b}", "Speakers"), entry("wasapi:{c}", "USB Audio")];
        let alone = list[1].clone();
        tell_apart(&mut list);
        assert_ne!(list[0].detail, list[2].detail);
        assert_eq!(list[1], alone);
    }

    #[test]
    fn the_system_host_leads_the_automatic_order() {
        let sorted = |hosts: &[&str], jack_owns_device: bool| {
            let mut hosts = ids(hosts);
            hosts.sort_by_key(|id| rank_on(id, jack_owns_device));
            hosts
        };
        // Windows and macOS: ASIO and JACK after the system host.
        assert_eq!(sorted(&["asio", "wasapi", "jack"], false), ids(&["wasapi", "asio", "jack"]));
        assert_eq!(sorted(&["jack", "coreaudio"], false), ids(&["coreaudio", "jack"]));
        // Linux: the sound server, then JACK (it owns the device when it runs), then the raw device.
        assert_eq!(sorted(&["alsa", "jack", "pipewire"], true), ids(&["pipewire", "jack", "alsa"]));
        assert_eq!(sorted(&["alsa", "jack"], true), ids(&["jack", "alsa"]));
        assert_eq!(sorted(&["alsa"], true), ids(&["alsa"]));
    }

    #[test]
    fn the_platform_host_is_always_listed() {
        // Whatever the features, the built-in host (ALSA, CoreAudio, WASAPI) can be opened.
        let hosts = host_ids();
        assert!(!hosts.is_empty());
        assert!(hosts.iter().all(|h| !h.to_string().is_empty() && h.to_string() == h.to_string().to_ascii_lowercase() && !h.name().is_empty()));
    }
}
