//! Audio device selection: which audio system (cpal host), output and input device, sample rate
//! and buffer size to open. The choice is per machine (the app keeps it with its preferences, not
//! in sessions). Anything that cannot be honoured falls back to the system default: a device that
//! is unplugged, a rate or buffer size the device does not offer. Which audio systems there are
//! and the order they are tried in is in [`crate::host`].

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
    /// Audio system: a host id ([`AudioSystem::id`]: `"pipewire"`, `"jack"`, `"alsa"`, `"wasapi"`,
    /// `"asio"`, `"coreaudio"`, …). `None`: the automatic order (see [`crate::host`]).
    pub system: Option<String>,
    /// Output device id ([`DeviceInfo::id`]).
    pub output: Option<String>,
    /// Input device id ([`DeviceInfo::id`]).
    pub input: Option<String>,
    /// Device sample rate; the mix resamples when it differs from the session's.
    pub sample_rate: Option<u32>,
    /// Device buffer in frames.
    pub buffer_size: Option<u32>,
    /// Further output devices, each with the hardware outputs it plays ([`crate::extra`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_outputs: Vec<crate::extra::ExtraOutput>,
}

impl AudioConfig {
    /// This choice with the system and the devices as the ids `systems` lists them under.
    /// Preferences written before devices had ids hold names (`system: "ALSA"`,
    /// `output: "Speakers"`): a name that matches a listed system or device becomes its id. What
    /// matches nothing stays as it is, since the device may only be unplugged; opening falls back
    /// to the default for it (see [`device`]). So do the device names of a chosen system that is
    /// not listed (an ASIO choice read by a build without ASIO): a device of another system that
    /// happens to have the same name is not the one that was meant. Nor do names while
    /// `--audio-host` has another system in use than the one they were saved for: they are looked
    /// up there now, and the saved choice still means the saved system's device.
    #[must_use]
    pub fn with_ids(&self, systems: &[AudioSystem]) -> AudioConfig {
        self.with_ids_under(systems, crate::host::forced_host().as_deref())
    }

    fn with_ids_under(&self, systems: &[AudioSystem], forced: Option<&str>) -> AudioConfig {
        // Read the way stream opening reads it: any case, spaces around it, `auto` for no choice.
        let want = self.system.as_deref().and_then(crate::host::host_key);
        let system = want.as_deref().and_then(|want| find_system(systems, want));
        let chosen = want.is_some();
        let id = |want: &Option<String>, output: bool| {
            let automatic = |s: &&AudioSystem| if output { s.is_default } else { s.is_default_input };
            // The devices of the chosen system, else of the one the automatic order opens.
            let devices = if chosen { system } else { systems.iter().find(automatic) };
            let devices = devices.filter(|s| forced.is_none() || effective_system(systems, self, forced, output).is_some_and(|used| used.id == s.id));
            let found = want.as_deref().zip(devices).and_then(|(want, s)| listed_as(if output { &s.outputs } else { &s.inputs }, want));
            found.map(|d| d.id.clone()).or_else(|| want.clone())
        };
        AudioConfig {
            // A system that is not listed stays as it was written; `auto` and blank are no choice.
            system: system.map(|s| s.id.clone()).or_else(|| self.system.clone().filter(|_| chosen)),
            output: id(&self.output, true),
            input: id(&self.input, false),
            sample_rate: self.sample_rate,
            buffer_size: self.buffer_size,
            extra_outputs: self.extra_outputs.clone(),
        }
    }

    /// The device chosen for `direction`.
    pub(crate) fn device_for(&self, direction: crate::host::Direction) -> Option<&str> {
        match direction {
            crate::host::Direction::Output => self.output.as_deref(),
            crate::host::Direction::Input => self.input.as_deref(),
        }
    }

    /// The system asked for in `direction`, as a host id. With a system chosen, a device id counts
    /// for more: one chosen under `--audio-host` can be of another system than the other
    /// direction's, and only one is saved. With none chosen, the automatic order decides, so that
    /// a device of ALSA does not go around the sound server that has taken it since.
    pub(crate) fn system_for(&self, direction: crate::host::Direction) -> Option<String> {
        let system = self.system.as_deref().and_then(crate::host::host_key)?;
        Some(self.device_for(direction).and_then(crate::host::system_of).unwrap_or(system))
    }

    /// Choose `system`. As in the window's list, a device of another system goes: its id would
    /// open that system instead.
    pub fn choose_system(&mut self, system: Option<String>) {
        self.system = system;
        let Some(system) = self.system.as_deref().and_then(crate::host::host_key) else { return };
        for device in [&mut self.output, &mut self.input] {
            if device.as_deref().and_then(crate::host::system_of).is_some_and(|other| other != system) {
                *device = None;
            }
        }
    }

    /// This choice as it is to be kept, when it replaces `before`: in a run whose audio system the
    /// command line named (`--audio-host`), together with that system (see [`Self::kept_with`]).
    /// `opened` is the system the output opened on with this choice and `device_id` its device
    /// ([`DeviceInfo::id`]), both empty for none.
    #[must_use]
    pub fn kept_with_its_system(self, before: &AudioConfig, opened: &str, device_id: &str) -> AudioConfig {
        self.kept_under(before, crate::host::forced_host().as_deref(), opened, device_id)
    }

    fn kept_under(self, before: &AudioConfig, forced: Option<&str>, opened: &str, device_id: &str) -> AudioConfig {
        use crate::host::{Direction, JACK_PORTS, host_key, kept_device, pick, system_of};
        let choice = self.clone();
        // A name given along with another system than JACK is meant for a device of that one.
        let system = |cfg: &AudioConfig| cfg.system.as_deref().and_then(host_key);
        let elsewhere = system(&choice) != system(before) && system(&choice).is_some_and(|system| system != "jack");
        // Only what was chosen now: the name of the other direction may mean another interface by now.
        let device = |direction| {
            let chosen = choice.device_for(direction);
            let named = chosen.is_some_and(|device| system_of(device).is_none());
            if chosen == before.device_for(direction) || elsewhere {
                chosen.map(str::to_string)
            } else if named && direction == Direction::Output && device_id.starts_with(JACK_PORTS) {
                // The interface the output was wired to: looked up again, its name could mean another.
                Some(device_id.to_string())
            } else {
                kept_device(direction, &choice)
            }
        };
        let (output, input) = (device(Direction::Output), device(Direction::Input));
        let by_id = |kept: AudioConfig| AudioConfig { output: output.clone(), input: input.clone(), ..kept };
        let Some(forced) = forced else { return by_id(self) };
        // The open output is the best witness: an ASIO driver in use hides the others.
        let opened = host_key(opened);
        let serving = |direction| match direction {
            Direction::Output if opened.is_some() => opened.clone(),
            _ => pick(&choice, direction).map(|host| host.id().to_string()),
        };
        // An interface given by name brings along the system its id does.
        by_id(self).kept_with(before, forced, |direction| serving(direction).as_deref() == Some(forced))
    }

    /// This choice with the system it was made on, when it replaces `before` while `forced` wins
    /// over the chosen system. What is chosen then (a device by id or name, or Default) is a
    /// device of `forced`: kept with the system saved earlier, it would mean another one in the
    /// next run. So it brings `forced` along, unless the choice names another system itself, or a
    /// name or Default comes from another system because `forced` does not serve that direction
    /// (its server is not running).
    ///
    /// The device of the other direction stays as it was. By id it still opens on its own system
    /// ([`Self::system_for`]). If it is a name, the next run looks it up on `forced`, as this run
    /// does already; clearing it would lose the choice without a word. When `forced` does not
    /// serve both directions, or the other one is a name or Default, and what was chosen are ids,
    /// the saved system stays: the ids need no other, and that direction does. With no system
    /// saved, `forced` is: the automatic order would pass the chosen ids over.
    fn kept_with(mut self, before: &AudioConfig, forced: &str, serves: impl Fn(crate::host::Direction) -> bool) -> AudioConfig {
        use crate::host::Direction;
        let key = |cfg: &AudioConfig| cfg.system.as_deref().and_then(crate::host::host_key);
        let same_system = key(&self) == key(before);
        // The directions something of `forced` was chosen for, and whether by id.
        let chosen: Vec<bool> = [Direction::Output, Direction::Input]
            .into_iter()
            .filter(|&direction| self.device_for(direction) != before.device_for(direction))
            .filter_map(|direction| match self.device_for(direction).and_then(crate::host::system_of) {
                Some(system) => (system == forced).then_some(true),
                // A name, or Default: of the system in use, if no other was chosen along with it.
                None => (same_system && serves(direction)).then_some(false),
            })
            .collect();
        // Ids are all that was chosen, so a direction without one is one nobody changed.
        let by_system = |direction| self.device_for(direction).and_then(crate::host::system_of).is_none();
        let needs_saved = |direction| by_system(direction) || !serves(direction);
        let ids_do = key(&self).is_some() && chosen.iter().all(|by_id| *by_id) && (needs_saved(Direction::Output) || needs_saved(Direction::Input));
        if !chosen.is_empty() && !ids_do {
            self.system = Some(forced.to_string());
        }
        self
    }
}

/// The device among `devices` that `want` means: an id, or what settings from before devices had
/// ids hold, as when a stream opens ([`find_saved`]). Two JACK interfaces can be listed under one
/// name: it means neither.
pub fn listed_as<'a>(devices: &'a [DeviceInfo], want: &str) -> Option<&'a DeviceInfo> {
    let ambiguous = |d: &DeviceInfo| d.id.starts_with(crate::host::JACK_PORTS) && devices.iter().filter(|x| x.name == d.name).count() > 1;
    let named = |d: &&DeviceInfo| (d.name == want || d.known_as.iter().any(|known| known.name == want)) && !ambiguous(d);
    let with_id = |d: &&DeviceInfo| d.known_as.iter().any(|known| saved_with_id(want, &known.name, &known.id));
    devices.iter().find(|d| d.id == want).or_else(|| devices.iter().find(named)).or_else(|| devices.iter().find(with_id))
}

/// The device name in the saved choice `saved`; `None` for an id, which says little to a person and may
/// hold a serial number.
pub fn saved_by_name(saved: &str) -> Option<&str> {
    crate::host::system_of(saved).is_none().then_some(saved)
}

/// What to call `device` in a line of its own: its name, with the detail when another one of
/// `devices` has that name too.
pub fn telling_name(devices: &[DeviceInfo], device: &DeviceInfo) -> String {
    let shared = devices.iter().any(|d| d.name == device.name && d.id != device.id);
    if shared && !device.detail.is_empty() { format!("{} ({})", device.name, device.detail) } else { device.name.clone() }
}

/// What to call the open device `name` of this id, on the system called `host`: as it is listed
/// ([`telling_name`]), so that it is not taken for another one of that name which was chosen.
pub fn open_name(systems: &[AudioSystem], host: &str, output: bool, id: &str, name: &str) -> String {
    let devices = systems.iter().find(|s| s.name == host).map_or(&[][..], |s| if output { &s.outputs } else { &s.inputs });
    // An offered one is called as in the list ("Monitor of …"). The others have the system's own
    // name there, which can say less than `name` (PipeWire's `default_output`).
    let listed = devices.iter().find(|d| d.id == id && (d.offered || d.name == name));
    listed.map_or_else(|| name.to_string(), |d| telling_name(devices, d))
}

/// The listed system a host id or name (in any case) means.
fn find_system<'a>(systems: &'a [AudioSystem], want: &str) -> Option<&'a AudioSystem> {
    systems.iter().find(|s| s.id.eq_ignore_ascii_case(want) || s.name.eq_ignore_ascii_case(want))
}

/// The system an output (or input) stream opens on with this choice, as [`crate::host::pick`]
/// decides it: the one forced for this run (`--audio-host`, see [`crate::host::forced_host`]),
/// else the chosen one, else the first of the automatic order, in each case one that has
/// something to open for that direction (in the automatic order, by Default or as the device
/// chosen by id). So a settings window lists the devices of the system
/// the streams really use: not ALSA's while the command line forces JACK, and not those of a
/// chosen JACK whose server is not running. With nothing to open anywhere, the system that was
/// asked for, else the first.
pub fn effective_system<'a>(systems: &'a [AudioSystem], cfg: &AudioConfig, forced: Option<&str>, output: bool) -> Option<&'a AudioSystem> {
    // A system that was asked for is taken when it has a default device at all; the automatic
    // order also wants its output to reach something (see `host::has_default`).
    let has = |s: &&AudioSystem| if output { s.has_output } else { s.has_input };
    let automatic = |s: &&AudioSystem| if output { s.is_default } else { s.is_default_input };
    let direction = if output { crate::host::Direction::Output } else { crate::host::Direction::Input };
    // The forced one, then the chosen one, as far as they are listed (see `host::order`).
    let asked: Vec<&AudioSystem> = [forced.and_then(crate::host::host_key), cfg.system_for(direction)]
        .into_iter()
        .flatten()
        .filter_map(|want| find_system(systems, &want))
        .collect();
    let chosen = cfg.device_for(direction).filter(|device| crate::host::system_of(device).is_some());
    let by_id = |s: &&AudioSystem| chosen.is_some_and(|id| if output { &s.outputs } else { &s.inputs }.iter().any(|d| d.id == id));
    // ASIO lists no input while its output plays, and is taken at its word (see `host::pick`).
    let hidden = |s: &&AudioSystem| !output && s.id == "asio";
    let first_asked = asked.iter().copied().find(|s| has(s) || hidden(s));
    first_asked.or_else(|| systems.iter().find(|s| automatic(s) || by_id(s))).or(asked.first().copied()).or(systems.first())
}

/// One device as the settings window lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DeviceInfo {
    /// What [`AudioConfig::output`] and [`AudioConfig::input`] hold to choose this device.
    pub id: String,
    pub name: String,
    /// What tells it apart from its neighbours (`"2 ch · USB"`); may be empty.
    pub detail: String,
    /// What settings from before devices had ids can hold for it (see [`listed_as`]).
    #[serde(skip)]
    pub known_as: Vec<Ident>,
    pub is_default: bool,
    /// Whether a picker offers it. The others do the same as an offered one, but Default or a name
    /// saved before devices had ids opens them (ALSA's `default` and `sysdefault`).
    pub offered: bool,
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
    /// A device of `system` known by its name only, which is also its id there (see [`installed`]).
    fn name_only(system: &str, name: &str) -> DeviceInfo {
        DeviceInfo {
            id: format!("{}:{name}", system.to_ascii_lowercase()),
            name: name.to_string(),
            detail: String::new(),
            known_as: vec![Ident { name: name.to_string(), id: name.to_string() }],
            offered: true,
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

/// Whether a sound server may stand behind the device `id` of `host` (cpal's name or id of it): an
/// ALSA device that names no card, such as `default` and `pipewire`.
fn behind_server(host: &str, id: &str) -> bool {
    host.eq_ignore_ascii_case("ALSA") && !id.contains("CARD=")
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
    /// What [`AudioConfig::system`] holds to choose this system.
    pub id: String,
    pub name: String,
    /// The system the automatic order opens the output on: the first that has something to
    /// play to, which need not be the first listed (JACK without a running server has nothing).
    pub is_default: bool,
    /// The system the automatic order opens the input on.
    pub is_default_input: bool,
    /// Whether "Default" has an output to open here. It need not be one of `outputs`: PipeWire
    /// follows the desktop's default sink and JACK connects to the system ports.
    pub has_output: bool,
    /// Whether that output reaches something to play to. PipeWire with a microphone and no
    /// sink, and a JACK server without system playback ports, have a default output that plays
    /// to nothing: chosen, such a system still opens it; the automatic order passes it over.
    pub output_route: bool,
    /// Whether there is an input to open here, by "Default" or, on JACK, only by choosing one of
    /// `inputs`.
    pub has_input: bool,
    /// Whether "Default" opens an input here: a JACK server can have other interfaces and no
    /// system capture ports. The automatic order passes such a system over.
    pub input_route: bool,
    pub outputs: Vec<DeviceInfo>,
    pub inputs: Vec<DeviceInfo>,
}

/// The device's user-facing name. cpal 0.18 removed `DeviceTrait::name()` in favour of the
/// structured `description()`; `Display` for a device also formats that name but reports a
/// formatting error (which `to_string` would turn into a panic), so keep the fallible call here.
pub(crate) fn device_name(d: &cpal::Device) -> Option<String> {
    let name = d.description().ok()?.name().trim().to_owned();
    match name.as_str() {
        // PipeWire's names for "whatever the system default is".
        "default_output" | "default_input" | "default_sink" => Some("System default".to_owned()),
        // A node the host has no name for: its id says more.
        "" | "unknown" => d.id().ok().map(|id| id.to_string()),
        _ => Some(name),
    }
}

/// The id a device is listed and remembered by.
pub(crate) fn device_id(d: &cpal::Device) -> Option<String> {
    // Containers hide the first of these.
    let card_id =
        |number: u32| ["/proc/asound", "/sys/class/sound"].iter().find_map(|at| std::fs::read_to_string(format!("{at}/card{number}/id")).ok());
    d.id().ok().map(|id| lasting_id(&id.to_string(), card_id))
}

/// A listed id ([`device_id`]) without its audio system: what was saved for a device before its id
/// had that in front, and what goes with a system saved beside it.
pub(crate) fn own_id(id: &str) -> String {
    id.split_once(':').map_or(id, |(_, device)| device).to_string()
}

/// `id` with ALSA's own id of the card (`CARD=USB`) in place of its number, which is the order the
/// cards turned up in: after a restart another interface can have it. `card_id` finds that id.
fn lasting_id(id: &str, card_id: impl Fn(u32) -> Option<String>) -> String {
    let by_card_id = || {
        let (pcm, card) = id.strip_prefix("alsa:")?.split_once(":CARD=")?;
        let (number, rest) = card.split_at(card.find(',').unwrap_or(card.len()));
        let name = card_id(number.parse().ok()?)?;
        let name = name.trim();
        (!name.is_empty()).then(|| format!("alsa:{pcm}:CARD={name}{rest}"))
    };
    by_card_id().unwrap_or_else(|| id.to_string())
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
/// there (without the system, and with ALSA's number of the card).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ident {
    pub name: String,
    pub id: String,
}

/// Whether the id of `d` stands for one interface: not that of a Core Audio aggregate device, which can take its input
/// from one and its output from another, nor an ALSA device that doesn't name its card (set up by hand, it can do so too),
/// nor what stands for the default of a sound server. A JACK stream says nothing either: which interface it plays on is
/// what it is wired to.
pub(crate) fn one_device(d: &cpal::Device) -> bool {
    use cpal::traits::DeviceTrait;
    let kind = d.description().map(|about| about.interface_type()).ok();
    d.id().is_ok_and(|id| names_one_interface(id.host().name(), id.id(), kind))
}

fn names_one_interface(host: &str, id: &str, kind: Option<cpal::InterfaceType>) -> bool {
    let named = match host {
        "ALSA" => id.contains("CARD="),
        "PipeWire" => !crate::host::pipewire_alias(id),
        "JACK" => false,
        _ => true,
    };
    kind != Some(cpal::InterfaceType::Aggregate) && named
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
pub(crate) fn ident(d: &cpal::Device) -> Option<Ident> {
    Some(Ident { name: d.description().ok()?.name().to_owned(), id: d.id().map(|id| id.id().to_owned()).unwrap_or_default() })
}

/// What was added to the name of a device when another one had that name too, before devices were
/// saved by their id.
fn added(id: &str) -> String {
    format!(" ({id})")
}

/// Whether `saved` is the device of this name and id, saved with its id added. It does not depend
/// on the other devices, which may be gone by now.
fn saved_with_id(saved: &str, name: &str, id: &str) -> bool {
    let added = added(id);
    !id.is_empty() && saved.ends_with(&added) && saved.trim_end_matches(&added) == name.trim_end_matches(&added)
}

/// Whether the saved choice `saved` means the open device of this name and id ([`device_id`]).
#[cfg(any(test, all(windows, feature = "asio")))]
pub(crate) fn saved_as(saved: &str, name: &str, id: &str) -> bool {
    saved == id || saved == name || saved_with_id(saved, name, &own_id(id))
}

/// Names for `devices` that mean one device each, for what keeps a device by name
/// ([`crate::extra::ExtraOutput`]). The first device of a name keeps it, so a saved choice still
/// opens the device it did; the others get their id added, again if that is a device's own name.
fn list_names(devices: &[Ident]) -> Vec<String> {
    let name = |(i, d): (usize, &Ident)| {
        let mut name = d.name.clone();
        if !d.id.is_empty() && devices.iter().take(i).any(|other| other.name == d.name && other.id != d.id) {
            while devices.iter().any(|other| other.name == name) {
                name.push_str(&added(&d.id));
            }
        }
        name
    };
    devices.iter().enumerate().map(name).collect()
}

/// The name that means `device`, one of `devices`, and no other of them ([`list_names`]).
pub fn saved_name(devices: &[DeviceInfo], device: &DeviceInfo) -> String {
    let ident = |d: &DeviceInfo| d.known_as.first().cloned().unwrap_or_else(|| Ident { name: d.name.clone(), id: String::new() });
    let names = list_names(&devices.iter().map(ident).collect::<Vec<_>>());
    devices.iter().zip(names).find(|(d, _)| d.id == device.id).map_or_else(|| device.name.clone(), |(_, name)| name)
}

/// The device of `list` that `saved` means: the first of that name, else the one saved with its
/// id added. Goes through the list once and stops at the name, as going on is not free: ASIO
/// loads each driver.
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

/// The default output (or input) device of `host`.
pub(crate) fn default_device(host: &cpal::Host, output: bool) -> Option<cpal::Device> {
    if output { host.default_output_device() } else { host.default_input_device() }
}

/// The default device of `host` where it is a device of its own: ALSA's `default`, which the list
/// may show under another name or not at all. On the other systems it is one of the listed devices
/// (and asking for it is not free: ASIO loads a driver).
pub(crate) fn own_default(host: &cpal::Host, output: bool) -> Option<cpal::Device> {
    if host.id().name() == "ALSA" { default_device(host, output) } else { None }
}

/// What the settings window needs to know about a listed device. Only formats the streams can
/// convert count towards its channels, rates and buffer range.
fn describe(listed: crate::host::Listed, default_id: Option<&str>) -> DeviceInfo {
    let ranges: Vec<&cpal::SupportedStreamConfigRange> = listed.ranges.iter().filter(|c| format_rank(c.sample_format()).is_some()).collect();
    let channel_counts: Vec<u16> = ranges.iter().map(|c| c.channels()).collect();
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
    DeviceInfo {
        is_default: default_id == Some(listed.id.as_str()),
        offered: listed.offered,
        server: listed.id.split_once(':').is_some_and(|(host, id)| behind_server(host, id)),
        id: listed.id,
        name: listed.name,
        detail: listed.detail,
        known_as: listed.known_as,
        max_channels,
        channel_counts,
        sample_rates,
        rate_ranges,
        buffer_min,
        buffer_max,
        name_only: false,
    }
}

/// Every audio system this build can open on this machine, with its devices, in the automatic
/// order. Enumerating can take a moment (some systems probe each device): call it when the
/// settings window opens, not every frame.
///
/// `in_use` are the audio systems the open output and input run on (the systems the devices were
/// opened on, not the ones chosen since), none when nothing is open. ASIO cannot list its
/// drivers while this process holds one: cpal loads each driver in turn to read what it offers,
/// ASIO allows one loaded driver per process, and cpal ends the list at the first other driver.
/// So while ASIO is in use, its list is what is known of its drivers (the last list taken while
/// none was open, and the open one as it was opened), brought up to date with what can still be
/// listed, and completed by name with the other installed drivers (see [`remember`]).
pub fn audio_systems(in_use: &[&str]) -> Vec<AudioSystem> {
    use crate::host::Direction;
    let mut systems: Vec<AudioSystem> = crate::host::host_ids()
        .into_iter()
        .filter_map(|id| {
            let host = cpal::host_from_id(id).ok()?;
            let def_out = host.default_output_device().as_ref().and_then(device_id);
            let def_in = host.default_input_device().as_ref().and_then(device_id);
            let list = |direction: Direction, default: Option<&str>| -> Vec<DeviceInfo> {
                crate::host::listed(&host, direction).into_iter().map(|entry| describe(entry, default)).collect()
            };
            let (outputs, inputs) = (list(Direction::Output, def_out.as_deref()), list(Direction::Input, def_in.as_deref()));
            let name = id.name();
            let held = lists_only_when_idle(name) && in_use.iter().any(|u| u.eq_ignore_ascii_case(name));
            let (outputs, inputs) = if lists_only_when_idle(name) {
                let installed = if held { installed(name) } else { None };
                remember(name, outputs, inputs, held, installed.as_deref())
            } else {
                (outputs, inputs)
            };
            // Nor does it tell its default while one of its drivers is open: one that is known does.
            let has = |direction: Direction, automatic: bool| {
                let known = if direction == Direction::Output { &outputs } else { &inputs };
                crate::host::has_default(&host, direction, automatic) || (held && !known.is_empty())
            };
            Some(AudioSystem {
                id: id.to_string(),
                name: name.to_string(),
                is_default: false,
                is_default_input: false,
                has_output: has(Direction::Output, false),
                output_route: has(Direction::Output, true),
                has_input: has(Direction::Input, false),
                input_route: has(Direction::Input, true),
                outputs,
                inputs,
            })
        })
        .collect();
    // The same test the automatic order makes when it opens a stream.
    if let Some(system) = systems.iter_mut().find(|s| s.output_route) {
        system.is_default = true;
    }
    if let Some(system) = systems.iter_mut().find(|s| s.input_route) {
        system.is_default_input = true;
    }
    systems
}

/// The configuration for a stream that is wired to a JACK interface afterwards: `channels` wide
/// (one per port of the interface, see [`crate::host::group_ports`]) at the first of `rates` the
/// host runs at, in the best sample format the streams convert.
pub(crate) fn port_group_config(configs: &[cpal::SupportedStreamConfigRange], rates: &[u32], channels: u16) -> Option<cpal::SupportedStreamConfig> {
    rates.iter().find_map(|rate| supported_format_config(configs, *rate, channels.max(1)))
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
        Some(names) if held => with_installed(system, outputs, inputs, names),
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
    let offers = |direction| crate::host::listed_device(device, direction).map(|entry| describe(entry, None)).into_iter().collect();
    let (outputs, inputs) = (offers(crate::host::Direction::Output), offers(crate::host::Direction::Input));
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
fn with_installed(
    system: &str,
    mut outputs: Vec<DeviceInfo>,
    mut inputs: Vec<DeviceInfo>,
    installed: &[String],
) -> (Vec<DeviceInfo>, Vec<DeviceInfo>) {
    let unknown: Vec<&String> = installed.iter().filter(|n| !outputs.iter().chain(&inputs).any(|d| &d.name == *n)).collect();
    for name in unknown {
        outputs.push(DeviceInfo::name_only(system, name));
        inputs.push(DeviceInfo::name_only(system, name));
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

/// The audio system to open an output (or input) stream on: the one the command line forced,
/// else the chosen one, else the first of the automatic order, in each case one that has a
/// device for that direction (see [`crate::host`]). With no such system, the platform's own.
pub(crate) fn host(cfg: &AudioConfig, output: bool) -> cpal::Host {
    crate::host::pick(cfg, crate::host::Direction::of(output)).unwrap_or_else(cpal::default_host)
}

/// The output (or input) device of `host` that `want` means, when it is there: a device id, or
/// what settings from before devices had ids hold ([`find_saved`]).
pub(crate) fn chosen_device(host: &cpal::Host, want: Option<&str>, output: bool) -> Option<cpal::Device> {
    let want = want?;
    // A JACK interface is no device: the stream opens on the host's one and is wired afterwards.
    if want.starts_with(crate::host::JACK_PORTS) {
        return crate::host::group_ports(crate::host::Direction::of(output), host, Some(want)).and_then(|_| default_device(host, output));
    }
    // The default's name means the default, though another device can have it too.
    let own = own_default(host, output);
    if own.as_ref().is_some_and(|d| device_id(d).as_deref() == Some(want) || ident(d).is_some_and(|own| own.name == want)) {
        return own;
    }
    let id = want.parse::<cpal::DeviceId>().ok();
    // An id finds any device of the host: a microphone is no output.
    let fits = |d: &cpal::Device| if output { d.supports_output() } else { d.supports_input() };
    // As it is listed first: cpal does not know ALSA's `sysdefault:CARD=USB` by its own id, nor
    // a card's `hw` by the id of the card.
    let listed = |id: &str| host.devices().ok()?.find(|d| device_id(d).as_deref() == Some(id) && fits(d));
    let by_id = id.as_ref().and_then(|id| listed(want).or_else(|| host.device_by_id(id).filter(fits)));
    by_id.or_else(|| {
        // The list has names of its own there: an output that is recorded is the "Monitor of" it.
        if host.id().name() == "PipeWire" {
            let list: Vec<DeviceInfo> =
                crate::host::listed(host, crate::host::Direction::of(output)).into_iter().map(|entry| describe(entry, None)).collect();
            return listed(&listed_as(&list, want)?.id);
        }
        let devices = if output { host.output_devices().ok() } else { host.input_devices().ok() };
        devices.and_then(|list| find_saved(want, list, ident))
    })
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

/// The output (or input) devices of `host` to try for the choice `want`
/// ([`crate::host::interface_id`]), in order, whether the system default is what is wanted (nothing
/// is chosen, or it is not there) and how many candidates at the front are not fallbacks
/// ([`lazy_candidates`]): the device `want` means when the host has it, else the default then, on
/// ALSA, the fallbacks [`fallback_devices`] picks.
pub(crate) fn candidates(host: &cpal::Host, want: Option<&str>, output: bool) -> (impl Iterator<Item = cpal::Device>, bool, usize) {
    let chosen = chosen_device(host, want, output);
    let default = if chosen.is_none() {
        if let Some(want) = want {
            // A device remembered for another system (the command line or the automatic order
            // chose this one) is not worth a warning.
            if crate::host::system_of(want).is_some_and(|system| system != host.id().to_string()) {
                log::debug!("audio device `{want}` belongs to another audio system than {}; using the default", host.id().name());
            } else {
                log::warn!("audio device `{want}` is not available; using the default");
            }
        }
        default_device(host, output)
    } else {
        None
    };
    lazy_candidates(chosen, move || default, move |tried| fallback_devices(host, tried, output))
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
        device_id(self).filter(|id| !id.is_empty() && one_device(self))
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

/// Whether the input opens on the audio system `output`, where the output is about to open, and so
/// may open before it: it does when `input` (the system [`host`] gives for the input) is that one
/// too, or when it follows the output ([`input_follows_output`], with `chosen`). Each direction has
/// a system of its own: with JACK chosen and an output given by its Core Audio id, the default input
/// is JACK's, not the microphone Core Audio has as its default.
pub(crate) fn input_on_output_system(output: &str, input: impl FnOnce() -> &'static str, chosen: bool) -> bool {
    input_follows_output(output, chosen) || input() == output
}

/// The device `cfg` chooses for output (or input), else the system default when it chooses none;
/// an ASIO input left at Default is the output's device ([`input_follows_output`]). A chosen
/// device that is not there gives `None`: the input does not open first in its place.
pub(crate) fn chosen_or_default(host: &cpal::Host, cfg: &AudioConfig, output: bool) -> Option<cpal::Device> {
    let output = output || input_follows_output(host.id().name(), cfg.input.is_some());
    match cfg.device_for(crate::host::Direction::of(output)) {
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

/// The output device of `host` that the saved `name` ([`saved_name`], or an id) means, and no other
/// in its place.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn saved_output(host: &cpal::Host, name: &str) -> Option<cpal::Device> {
    chosen_device(host, Some(name), true)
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

    /// The input opens before the output only on the output's audio system: with JACK chosen for the
    /// input and a Core Audio output, Core Audio's default microphone would be opened in its place.
    #[test]
    fn an_input_on_another_audio_system_does_not_open_first() {
        for chosen in [false, true] {
            assert!(input_on_output_system("CoreAudio", || "CoreAudio", chosen));
            assert!(!input_on_output_system("CoreAudio", || "JACK", chosen), "chosen: {chosen}");
        }
        assert!(!input_on_output_system("ASIO", || "WASAPI", true));
        // Left at Default under ASIO, the input is the output's driver (`Player::open_input`).
        assert!(input_on_output_system("ASIO", || "WASAPI", false));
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
        let sizes = |min, max| cpal::SupportedBufferSize::Range { min, max };
        // (chosen, what the device supports, requested)
        let cases = [
            (Some(256), sizes(64, 1024), cpal::BufferSize::Fixed(256)),
            (Some(64), sizes(64, 1024), cpal::BufferSize::Fixed(64)),
            (Some(1024), sizes(64, 1024), cpal::BufferSize::Fixed(1024)),
            // Outside the range: the device's default (and a `BufferNote` says so).
            (Some(32), sizes(64, 1024), cpal::BufferSize::Default),
            (Some(4096), sizes(64, 1024), cpal::BufferSize::Default),
            // A device with one size only (a JACK server, shared-mode WASAPI).
            (Some(480), sizes(480, 480), cpal::BufferSize::Fixed(480)),
            (Some(128), sizes(480, 480), cpal::BufferSize::Default),
            // A range that makes no sense is not trusted.
            (Some(256), sizes(1024, 64), cpal::BufferSize::Default),
            (None, sizes(64, 1024), cpal::BufferSize::Default),
            (None, cpal::SupportedBufferSize::Unknown, cpal::BufferSize::Default),
            (Some(128), cpal::SupportedBufferSize::Unknown, cpal::BufferSize::Fixed(128)),
            (Some(1 << 20), cpal::SupportedBufferSize::Unknown, cpal::BufferSize::Default),
            (Some(8), cpal::SupportedBufferSize::Unknown, cpal::BufferSize::Default),
        ];
        for (want, supported, expected) in cases {
            assert_eq!(buffer_size(want, &supported), expected, "{want:?} on {supported:?}");
        }
        let d = info("alsa:hw:CARD=USB,DEV=0", "x", &[range(2, 48_000, 48_000, cpal::SampleFormat::F32)]);
        assert_eq!((d.buffer_min, d.buffer_max), (Some(64), Some(1024)));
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
        let listed = |id: &str| DeviceInfo { buffer_min: Some(1), buffer_max: Some(1 << 20), ..info(id, "x", &[]) };
        let (server, card) = (listed("alsa:default"), listed("alsa:hw:CARD=USB,DEV=0"));
        assert!(!listed("pipewire:sink").server && !listed("jack-ports:system").server, "their own hosts are no ALSA plugin");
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
        let device = |rate_ranges: Vec<(u32, u32)>| DeviceInfo { rate_ranges, ..info("alsa:default", "x", &[]) };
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

    /// A listed device with these configurations, described for the settings window.
    fn info(id: &str, name: &str, ranges: &[cpal::SupportedStreamConfigRange]) -> DeviceInfo {
        describe(
            crate::host::Listed { id: id.into(), name: name.into(), ranges: ranges.to_vec(), offered: true, ..Default::default() },
            Some("default-id"),
        )
    }

    /// An audio system with these devices; `default`: the one the automatic order opens.
    fn system(id: &str, name: &str, default: bool, outputs: Vec<DeviceInfo>, inputs: Vec<DeviceInfo>) -> AudioSystem {
        AudioSystem {
            id: id.into(),
            name: name.into(),
            is_default: default,
            is_default_input: default,
            has_output: !outputs.is_empty(),
            output_route: !outputs.is_empty(),
            has_input: !inputs.is_empty(),
            input_route: !inputs.is_empty(),
            outputs,
            inputs,
        }
    }

    /// A stream wired to a JACK interface has one channel per port of it: a one-port interface
    /// gets a mono stream (the mix folds into it, so nothing panned right is lost) and a
    /// four-input one a four-channel stream, whatever rate the session asks for.
    #[test]
    fn a_jack_stream_is_as_wide_as_the_interface_it_is_wired_to() {
        // What cpal's JACK host offers: every channel count at the server's rate.
        let jack: Vec<_> = (1..=64).map(|channels| range(channels, 48_000, 48_000, cpal::SampleFormat::F32)).collect();
        let at = |rates: &[u32], ports| port_group_config(&jack, rates, ports).map(|c| (c.sample_rate(), c.channels()));
        assert_eq!(at(&[48_000], 1), Some((48_000, 1)));
        assert_eq!(at(&[48_000], 4), Some((48_000, 4)));
        // A rate the server does not run at is passed over for the one it does.
        assert_eq!(at(&[44_100, 48_000], 4), Some((48_000, 4)));
        assert_eq!(at(&[44_100], 4), None);
        // More ports than the host has channels: as many as it has.
        assert_eq!(at(&[48_000], 200), Some((48_000, 64)));
        assert_eq!(at(&[48_000], 0), Some((48_000, 1)));
    }

    #[test]
    fn a_device_is_described_by_the_formats_the_streams_convert() {
        // F64 is not converted: its wider channel count, rates and buffer range do not count.
        let wide_f64 = cpal::SupportedStreamConfigRange::new(
            8,
            44_100,
            192_000,
            cpal::SupportedBufferSize::Range { min: 16, max: 8192 },
            cpal::SampleFormat::F64,
        );
        let d = info(
            "alsa:hw:CARD=0,DEV=0",
            "Interface",
            &[wide_f64, range(2, 44_100, 48_000, cpal::SampleFormat::I32), range(1, 96_000, 96_000, cpal::SampleFormat::I16)],
        );
        assert_eq!((d.id.as_str(), d.name.as_str(), d.is_default), ("alsa:hw:CARD=0,DEV=0", "Interface", false));
        assert_eq!((d.max_channels, d.sample_rates.as_slice()), (2, &[44_100, 48_000, 96_000][..]));
        assert_eq!((d.buffer_min, d.buffer_max), (Some(64), Some(1024)));
        // A device with no format the streams convert is still listed, with nothing to choose.
        let f64_only = info("alsa:hw:CARD=1,DEV=0", "Odd", &[wide_f64]);
        assert_eq!((f64_only.max_channels, f64_only.sample_rates.len(), f64_only.buffer_min), (0, 0, None));
        assert!(info("default-id", "Speakers", &[]).is_default);
    }

    #[test]
    fn a_jack_port_group_offers_what_the_server_runs_at() {
        // No cpal device stands behind it: the rate and the buffer are the server's. The dialog
        // offered no rate at all, and every buffer size, none of which could be had.
        let id = format!("{}Scarlett 2i2", crate::host::JACK_PORTS);
        let at = |buffer| {
            let size = cpal::SupportedBufferSize::Range { min: buffer, max: buffer };
            info(&id, "Scarlett 2i2", &[cpal::SupportedStreamConfigRange::new(2, 48_000, 48_000, size, cpal::SampleFormat::F32)])
        };
        let d = at(128);
        assert_eq!((d.id.as_str(), d.max_channels, d.sample_rates.as_slice()), (id.as_str(), 2, &[48_000][..]));
        assert_eq!(d.buffer_sizes(48_000), [128]);
        assert!(at(96).buffer_sizes(48_000).is_empty(), "not a size the list has: only the device default is left");
        let systems = [system("jack", "JACK", true, vec![d], Vec::new())];
        let chosen = AudioConfig { system: Some("jack".into()), output: Some(id.clone()), ..Default::default() };
        assert_eq!(chosen.with_ids(&systems), chosen);
    }

    /// With ALSA saved and `--audio-host jack`, a JACK interface applied in the window was kept
    /// with ALSA: the next run opened the ALSA default and the choice was lost.
    #[test]
    fn a_jack_output_given_by_name_is_kept_as_the_interface_it_was_wired_to() {
        let output = |device: &str| AudioConfig { output: Some(device.into()), ..AudioConfig::default() };
        let (before, wired) = (AudioConfig::default(), "jack-ports:Scarlett 2i2 USB");
        assert_eq!(output("Scarlett").kept_with_its_system(&before, "JACK", wired), output(wired));
        let buffer = AudioConfig { buffer_size: Some(256), ..output("Scarlett") };
        assert_eq!(buffer.clone().kept_with_its_system(&output("Scarlett"), "JACK", wired), buffer, "nobody chose a device");
    }

    /// Given by name, a JACK output took the saved system away from the input, which is left at
    /// Default: the next run then recorded from another system than the same output given by id.
    #[test]
    fn a_jack_output_given_by_name_keeps_the_system_its_id_keeps() {
        let (alsa, wired) = (AudioConfig { system: Some("alsa".into()), ..Default::default() }, "jack-ports:Scarlett 2i2 USB");
        let by_id = AudioConfig { output: Some(wired.into()), ..alsa.clone() };
        let by_name = AudioConfig { output: Some("Scarlett".into()), ..alsa.clone() };
        for picked in [by_id.clone(), by_name] {
            assert_eq!(picked.kept_under(&alsa, Some("jack"), "JACK", wired), by_id);
        }
    }

    /// Kept by the id of the JACK interface that opened for it, a name given along with another
    /// system opened JACK in the next run, not the system that was chosen.
    #[test]
    fn a_name_given_along_with_another_system_is_kept_for_that_system() {
        let named = |system: &str| AudioConfig { system: Some(system.into()), output: Some("Scarlett".into()), ..Default::default() };
        let before = AudioConfig { system: Some("pipewire".into()), ..Default::default() };
        let kept = |choice: AudioConfig| choice.kept_under(&before, Some("jack"), "JACK", "jack-ports:Scarlett 2i2 USB");
        assert_eq!(kept(named("alsa")), named("alsa"));
        assert_eq!(kept(named("jack")).output.as_deref(), Some("jack-ports:Scarlett 2i2 USB"), "JACK was chosen with it");
    }

    #[test]
    fn a_device_chosen_under_a_forced_host_is_kept_with_that_host() {
        let some = |s: &str| Some(s.to_string());
        let alsa = AudioConfig { system: some("alsa"), output: some("alsa:hw:0"), input: some("alsa:hw:1"), ..Default::default() };
        let picked = AudioConfig { output: some("jack-ports:Scarlett"), ..alsa.clone() };
        let kept = picked.clone().kept_with(&alsa, "jack", |_| true);
        assert_eq!(kept, AudioConfig { system: some("jack"), ..picked.clone() }, "the input nobody changed stays");
        // JACK has no inputs here: ALSA is still what the input opens on, and the id says JACK.
        assert_eq!(picked.clone().kept_with(&alsa, "jack", |direction| direction == crate::host::Direction::Output), picked);
        // Nor has it outputs here: an output given by name is ALSA's, and needs ALSA to stay.
        let by_name = AudioConfig { output: some("Speakers"), ..alsa.clone() };
        let picked_input = AudioConfig { input: some("jack-ports:Scarlett"), ..by_name.clone() };
        assert_eq!(picked_input.clone().kept_with(&by_name, "jack", |direction| direction == crate::host::Direction::Input), picked_input);
        // With both on JACK the name is still ALSA's: another device's id does not change that.
        assert_eq!(picked_input.clone().kept_with(&by_name, "jack", |_| true), picked_input);
        // And Default is ALSA's default.
        let default = AudioConfig { output: None, ..alsa.clone() };
        let picked_input = AudioConfig { input: some("jack-ports:Scarlett"), ..default.clone() };
        assert_eq!(picked_input.clone().kept_with(&default, "jack", |_| true), picked_input);
        // The same for a system whose devices have ids of its own, with nothing saved before.
        let other = cpal::ALL_HOSTS.iter().map(ToString::to_string).find(|host| host != "jack").unwrap();
        let picked_input = AudioConfig { input: Some(format!("{other}:mic")), ..Default::default() };
        assert_eq!(picked_input.kept_with(&AudioConfig::default(), &other, |_| true).system, Some(other.clone()));
        // A device given by name (`setup.hardware`), and Default, mean the system in use as well.
        for output in [some("Speakers"), None] {
            let choice = AudioConfig { output: output.clone(), ..alsa.clone() };
            let kept = choice.clone().kept_with(&alsa, "pipewire", |_| true);
            assert_eq!((kept.system, kept.output), (some("pipewire"), output));
            // Its server is not running, so the outputs are those of the saved system.
            assert_eq!(choice.clone().kept_with(&alsa, "pipewire", |direction| direction == crate::host::Direction::Input), choice);
        }
        // Not when another system is chosen with it, as the window's system list does, or the id
        // is of another system.
        let system = AudioConfig { system: some("coreaudio"), ..Default::default() };
        assert_eq!(system.clone().kept_with(&alsa, "jack", |_| true), system);
        let elsewhere = AudioConfig { output: Some(format!("{other}:x")), ..alsa.clone() };
        assert_eq!(elsewhere.clone().kept_with(&alsa, "jack", |_| true), elsewhere);
        // Another setting changed: the saved system and devices stay.
        let rate = AudioConfig { sample_rate: Some(48_000), ..alsa.clone() };
        assert_eq!(rate.clone().kept_with(&alsa, "jack", |_| true), rate);
    }

    /// One system is saved, and `--audio-host` can leave the two directions on different ones: the
    /// input opened on the saved system, which does not have the chosen device.
    #[test]
    fn a_device_id_opens_on_its_own_system() {
        use crate::host::Direction::{Input, Output};
        let mut cfg = AudioConfig {
            system: Some("ALSA".into()),
            output: Some("Speakers".into()),
            input: Some("jack-ports:Scarlett".into()),
            ..Default::default()
        };
        assert_eq!((cfg.system_for(Output).as_deref(), cfg.system_for(Input).as_deref()), (Some("alsa"), Some("jack")));
        // Another system chosen afterwards wins, as in the window: its devices take over.
        cfg.choose_system(Some("PipeWire".into()));
        assert_eq!((cfg.input.as_deref(), cfg.system_for(Input).as_deref()), (None, Some("pipewire")));
        assert_eq!(cfg.output.as_deref(), Some("Speakers"), "a name may be there too");
        // No system chosen: the automatic order, whatever the id says.
        let automatic = AudioConfig { input: Some("jack-ports:Scarlett".into()), ..Default::default() };
        assert_eq!(automatic.system_for(Input), None);
    }

    /// Preferences written before devices had ids hold the system's and the devices' names.
    /// Card 0 is another interface after a restart; its own id goes with it.
    #[test]
    fn an_alsa_device_is_remembered_by_the_id_of_its_card() {
        let cards = |number: u32| ["USB\n", "Microphone\n", ""].get(number as usize).map(ToString::to_string);
        for (id, kept) in [
            ("alsa:hw:CARD=0,DEV=0", "alsa:hw:CARD=USB,DEV=0"),
            ("alsa:plughw:CARD=1,DEV=2", "alsa:plughw:CARD=Microphone,DEV=2"),
            ("alsa:sysdefault:CARD=1", "alsa:sysdefault:CARD=Microphone"),
            // Nothing to put there, or nothing to replace.
            ("alsa:hw:CARD=2,DEV=0", "alsa:hw:CARD=2,DEV=0"),
            ("alsa:hw:CARD=7,DEV=0", "alsa:hw:CARD=7,DEV=0"),
            ("alsa:hw:CARD=USB,DEV=0", "alsa:hw:CARD=USB,DEV=0"),
            ("alsa:pipewire", "alsa:pipewire"),
            ("other:hw:CARD=0,DEV=0", "other:hw:CARD=0,DEV=0"),
        ] {
            assert_eq!(lasting_id(id, cards), kept);
        }
    }

    #[test]
    fn names_from_older_preferences_become_ids() {
        let device = |id: &str, name: &str| info(id, name, &[range(2, 48_000, 48_000, cpal::SampleFormat::F32)]);
        let systems = [
            system(
                "pipewire",
                "PipeWire",
                true,
                vec![device("pipewire:alsa_output.usb-X", "Scarlett 2i2")],
                vec![device("pipewire:alsa_input.usb-X", "Scarlett 2i2")],
            ),
            system(
                "alsa",
                "ALSA",
                false,
                vec![device("alsa:hw:CARD=USB,DEV=0", "Scarlett 2i2 USB, USB Audio"), device("alsa:pipewire", "PipeWire Sound Server")],
                vec![device("alsa:hw:CARD=USB,DEV=0", "Scarlett 2i2 USB, USB Audio")],
            ),
        ];
        let old = AudioConfig {
            system: Some("ALSA".into()),
            output: Some("PipeWire Sound Server".into()),
            input: Some("Scarlett 2i2 USB, USB Audio".into()),
            sample_rate: Some(48_000),
            buffer_size: Some(256),
            ..Default::default()
        };
        let new = old.with_ids(&systems);
        assert_eq!(new.system.as_deref(), Some("alsa"));
        assert_eq!(new.output.as_deref(), Some("alsa:pipewire"));
        assert_eq!(new.input.as_deref(), Some("alsa:hw:CARD=USB,DEV=0"));
        assert_eq!((new.sample_rate, new.buffer_size), (Some(48_000), Some(256)));
        // Ids stay as they are.
        assert_eq!(new.with_ids(&systems), new);
        // No system chosen: the devices of the one the automatic order opens.
        let default_system = AudioConfig { output: Some("Scarlett 2i2".into()), ..Default::default() }.with_ids(&systems);
        assert_eq!((default_system.system, default_system.output.as_deref()), (None, Some("pipewire:alsa_output.usb-X")));
        // A system or device that is not there now (unplugged, server not running) is kept.
        let gone = AudioConfig { system: Some("JACK".into()), output: Some("Speakers".into()), input: Some("Mic".into()), ..Default::default() };
        assert_eq!(gone.with_ids(&systems), gone);
        // Two JACK interfaces listed under one name: the first may be the wrong one.
        let twins = vec![device("jack-ports:Foo Foo", "Foo"), device("jack-ports:Foo", "Foo")];
        let jack = [system("jack", "JACK", true, twins.clone(), twins)];
        let by_name = AudioConfig { system: Some("jack".into()), input: Some("Foo".into()), ..Default::default() };
        assert_eq!(by_name.with_ids(&jack), by_name);
        let by_id = AudioConfig { input: Some("jack-ports:Foo".into()), ..by_name };
        assert_eq!(by_id.with_ids(&jack), by_id);
        // `--audio-host jack` opens JACK's Scarlett for the name: ALSA's id would not find it.
        let same = |id: &str| vec![device(id, "Scarlett")];
        let both = [system("jack", "JACK", false, same("jack-ports:S"), Vec::new()), system("alsa", "ALSA", true, same("alsa:hw:0"), Vec::new())];
        let saved = AudioConfig { system: Some("alsa".into()), output: Some("Scarlett".into()), ..Default::default() };
        assert_eq!(saved.with_ids_under(&both, Some("jack")), saved);
        assert_eq!(saved.with_ids_under(&both, None).output.as_deref(), Some("alsa:hw:0"));
        // Nor does a device of the default system stand in for one of a system that is not there,
        // whatever its name: the choice must still mean that system's device when it is back.
        let other_host = AudioConfig {
            system: Some("ASIO".into()),
            output: Some("Scarlett 2i2".into()),
            input: Some("Scarlett 2i2".into()),
            ..Default::default()
        };
        assert_eq!(other_host.with_ids(&systems), other_host);
        let unplugged = AudioConfig { system: Some("alsa".into()), output: Some("Speakers".into()), ..Default::default() }.with_ids(&systems);
        assert_eq!((unplugged.system.as_deref(), unplugged.output.as_deref()), (Some("alsa"), Some("Speakers")));
        assert_eq!(AudioConfig::default().with_ids(&systems), AudioConfig::default());
        // The system is read the way stream opening reads it: spaces and case do not hide it,
        // and `auto` or blank is no choice (the default system's devices, and no system kept).
        let spaced =
            AudioConfig { system: Some(" ALSA ".into()), output: Some("PipeWire Sound Server".into()), ..Default::default() }.with_ids(&systems);
        assert_eq!((spaced.system.as_deref(), spaced.output.as_deref()), (Some("alsa"), Some("alsa:pipewire")));
        for none in ["auto", " "] {
            let auto = AudioConfig { system: Some(none.into()), output: Some("Scarlett 2i2".into()), ..Default::default() }.with_ids(&systems);
            assert_eq!((auto.system, auto.output.as_deref()), (None, Some("pipewire:alsa_output.usb-X")), "{none:?}");
        }
        // The automatic order opens the output on one system and the input on another (the first
        // has nothing to record from): each name is looked up where its stream opens.
        let mut split = systems.clone();
        split[0].is_default_input = false;
        split[1].is_default_input = true;
        let names = AudioConfig { output: Some("Scarlett 2i2".into()), input: Some("Scarlett 2i2 USB, USB Audio".into()), ..Default::default() };
        let ids = names.with_ids(&split);
        assert_eq!((ids.output.as_deref(), ids.input.as_deref()), (Some("pipewire:alsa_output.usb-X"), Some("alsa:hw:CARD=USB,DEV=0")));
        // The first listed system has nothing to play to (JACK without a server): not the default.
        let mut no_server = systems.to_vec();
        no_server.insert(0, system("jack", "JACK", false, Vec::new(), Vec::new()));
        assert_eq!(
            AudioConfig { output: Some("Scarlett 2i2".into()), ..Default::default() }.with_ids(&no_server).output.as_deref(),
            Some("pipewire:alsa_output.usb-X")
        );
        assert_eq!(old.with_ids(&[]), old);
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

    /// The settings window lists the devices of the system the streams open on, which is not
    /// always the chosen one: the command line can force another, and a chosen system with
    /// nothing to open gives way to the automatic order.
    #[test]
    fn the_listed_devices_are_those_of_the_system_the_streams_open_on() {
        let d = || vec![info("x", "x", &[])];
        // JACK's server is not running; PipeWire has no microphone.
        let mut systems = [
            system("pipewire", "PipeWire", true, d(), Vec::new()),
            system("jack", "JACK", false, Vec::new(), Vec::new()),
            system("alsa", "ALSA", false, d(), d()),
        ];
        systems[0].is_default_input = false;
        systems[2].is_default_input = true;
        let id = |cfg: &AudioConfig, forced: Option<&str>, output| effective_system(&systems, cfg, forced, output).map(|s| s.id.as_str());
        // The window lists the devices of the system an id opens on, not of the saved one.
        let split = AudioConfig { system: Some("alsa".into()), input: Some("jack-ports:Scarlett".into()), ..Default::default() };
        let running = [system("jack", "JACK", false, d(), d()), system("alsa", "ALSA", true, d(), d())];
        let listed = |output| effective_system(&running, &split, None, output).map(|s| s.id.as_str());
        assert_eq!((listed(true), listed(false)), (Some("alsa"), Some("jack")));
        assert_eq!(id(&split, None, false), Some("alsa"), "JACK has no input to open here");
        // ASIO hides its inputs while it plays: another system's are not offered in their place.
        let playing = [system("wasapi", "WASAPI", true, d(), d()), system("asio", "ASIO", false, d(), Vec::new())];
        assert_eq!(
            effective_system(&playing, &AudioConfig { system: Some("asio".into()), ..Default::default() }, None, false).map(|s| s.id.as_str()),
            Some("asio")
        );
        let chose = |system: &str| AudioConfig { system: Some(system.into()), ..Default::default() };
        let auto = AudioConfig::default();
        assert_eq!((id(&auto, None, true), id(&auto, None, false)), (Some("pipewire"), Some("alsa")));
        // A chosen system holds, by id or by the name older preferences kept.
        assert_eq!((id(&chose("ALSA"), None, true), id(&chose("alsa"), None, false)), (Some("alsa"), Some("alsa")));
        // The command line wins over it; `auto` there lifts nothing but itself.
        assert_eq!(id(&chose("alsa"), Some("pipewire"), true), Some("pipewire"));
        assert_eq!(id(&chose("alsa"), Some("auto"), true), Some("alsa"));
        // A forced host this build does not have: the chosen one.
        assert_eq!(id(&chose("alsa"), Some("asio"), true), Some("alsa"));
        // Chosen or forced, but with nothing to open (no server; no microphone): the streams fall
        // back to the automatic order, and so does the list.
        assert_eq!((id(&chose("jack"), None, true), id(&chose("jack"), None, false)), (Some("pipewire"), Some("alsa")));
        assert_eq!(id(&chose("alsa"), Some("pipewire"), false), Some("alsa"));
        // A forced system without inputs leaves the input on the chosen one, not on the first.
        let mut recording = systems.clone();
        recording[0] = system("pipewire", "PipeWire", true, d(), d());
        recording[2].is_default_input = false;
        let input = |cfg: &AudioConfig, forced: Option<&str>| effective_system(&recording, cfg, forced, false).map(|s| s.id.as_str());
        assert_eq!((input(&chose("alsa"), Some("jack")), input(&auto, Some("jack"))), (Some("alsa"), Some("pipewire")));
        // An output's monitor can be recorded although PipeWire has no microphone for Default.
        let mut monitors = systems.clone();
        (monitors[0].has_input, monitors[0].input_route) = (true, false);
        monitors[0].inputs = vec![info("pipewire:alsa_output.usb-X", "Monitor of X", &[])];
        let monitor = AudioConfig { input: Some("pipewire:alsa_output.usb-X".into()), ..Default::default() };
        let gone = AudioConfig { input: Some("pipewire:alsa_output.usb-Y".into()), ..Default::default() };
        let input = |cfg: &AudioConfig| effective_system(&monitors, cfg, None, false).map(|s| s.id.as_str());
        assert_eq!((input(&monitor), input(&gone), input(&auto)), (Some("pipewire"), Some("alsa"), Some("alsa")));
        // A chosen or forced JACK whose server has no system playback ports still opens its
        // default output (only the automatic order passes it over): its devices are the ones listed.
        let mut unrouted = systems.clone();
        (unrouted[1].has_output, unrouted[1].output_route) = (true, false);
        let id = |cfg: &AudioConfig, forced: Option<&str>| effective_system(&unrouted, cfg, forced, true).map(|s| s.id.as_str());
        assert_eq!((id(&chose("jack"), None), id(&chose("alsa"), Some("jack"))), (Some("jack"), Some("jack")));
        assert_eq!(id(&auto, None), Some("pipewire"), "not asked for: passed over");
        // Nothing to open anywhere: the system that was asked for, else the first.
        let silent = [system("pipewire", "PipeWire", false, Vec::new(), Vec::new()), system("jack", "JACK", false, Vec::new(), Vec::new())];
        assert_eq!(effective_system(&silent, &chose("jack"), None, true).map(|s| s.id.as_str()), Some("jack"));
        assert_eq!(effective_system(&silent, &auto, None, true).map(|s| s.id.as_str()), Some("pipewire"));
        assert!(effective_system(&[], &auto, None, true).is_none());
    }

    #[test]
    fn unknown_systems_and_devices_fall_back_to_the_defaults() {
        // A system that does not exist: the one the automatic order opens.
        let cfg = AudioConfig { system: Some("No Such System".into()), ..Default::default() };
        assert_eq!(host(&cfg, true).id(), host(&AudioConfig::default(), true).id());
        // No device with this id or name exists: the default (or none, on a machine without audio).
        let h = host(&AudioConfig::default(), true);
        let default = h.default_output_device().as_ref().and_then(device_id);
        for missing in ["No Such Device 1234", "alsa:no-such-device-1234", "jack-ports:No Such Interface"] {
            assert!(chosen_device(&h, Some(missing), true).is_none(), "{missing}");
            let (mut list, is_default, _) = candidates(&h, Some(missing), true);
            assert!(is_default, "{missing}");
            if default.is_some() {
                assert_eq!(list.next().as_ref().and_then(device_id), default, "{missing}");
            }
        }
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

    /// The names that mean each of these `(name, id)` devices and no other ([`list_names`]).
    fn names(devices: &[(&str, &str)]) -> Vec<String> {
        list_names(&devices.iter().copied().map(ident_of).collect::<Vec<_>>())
    }

    fn ident_of((name, id): (&str, &str)) -> Ident {
        Ident { name: name.into(), id: id.into() }
    }

    /// An ALSA device that is listed under its first name here; the others are what else it goes by.
    fn known(id: &str, known_as: &[(&str, &str)]) -> DeviceInfo {
        DeviceInfo { known_as: known_as.iter().copied().map(ident_of).collect(), ..info(id, known_as[0].0, &[]) }
    }

    /// ALSA's list with PipeWire: `sysdefault`, the card itself, has the name cpal gives the
    /// default, so a saved default opened the card instead, past PipeWire and at its own buffer.
    #[test]
    fn the_defaults_name_means_no_other_device() {
        let (own, server) = ("Default Audio Device", "Default ALSA Output (currently PipeWire Media Server)");
        // As `host::listed` lists them: ALSA's default first, under both of its names.
        let list = [known("alsa:default", &[(own, "default"), (server, "default")]), known("alsa:sysdefault", &[(own, "sysdefault")])];
        let meant = |saved: &str| listed_as(&list, saved).map(|d| d.id.as_str());
        assert_eq!((meant(own), meant(server)), (Some("alsa:default"), Some("alsa:default")));
        assert_eq!(meant("Default Audio Device (sysdefault)"), Some("alsa:sysdefault"), "chosen by its own name");
        assert_ne!(telling_name(&list, &list[0]), telling_name(&list, &DeviceInfo { detail: "sysdefault".into(), ..list[1].clone() }));
    }

    /// The same on this machine: cpal lists ALSA's default under another name, or not at all.
    #[test]
    fn the_name_of_alsas_default_means_the_listed_default() {
        for host in crate::host::host_ids().into_iter().filter_map(|id| cpal::host_from_id(id).ok()) {
            for (output, direction) in [(true, crate::host::Direction::Output), (false, crate::host::Direction::Input)] {
                let Some(own) = own_default(&host, output) else { continue };
                let list: Vec<DeviceInfo> = crate::host::listed(&host, direction).into_iter().map(|entry| describe(entry, None)).collect();
                let meant = listed_as(&list, &ident(&own).unwrap().name).map(|d| d.id.clone());
                assert_eq!(meant, device_id(&own), "output: {output}");
            }
        }
    }

    /// On PipeWire an output can be recorded, and is listed as the monitor of it, a name cpal does
    /// not know: given to `ui.audio_device`, it opened the default microphone.
    #[test]
    fn a_name_from_the_pipewire_list_opens_the_listed_device() {
        for host in crate::host::host_ids().into_iter().filter(|id| id.name() == "PipeWire").filter_map(|id| cpal::host_from_id(id).ok()) {
            for (output, direction) in [(true, crate::host::Direction::Output), (false, crate::host::Direction::Input)] {
                let list: Vec<DeviceInfo> = crate::host::listed(&host, direction).into_iter().map(|entry| describe(entry, None)).collect();
                for device in &list {
                    let opens = chosen_device(&host, Some(&device.name), output).as_ref().and_then(device_id);
                    assert_eq!(opens, listed_as(&list, &device.name).map(|d| d.id.clone()), "{}", device.name);
                }
            }
        }
    }

    #[test]
    fn every_listed_name_means_one_device() {
        let listed = names(&[("Scarlett", "hw:0"), ("Speakers", "hw:1"), ("Scarlett", "plughw:0"), ("Scarlett", "front:0")]);
        let distinct: std::collections::HashSet<&String> = listed.iter().collect();
        assert_eq!(distinct.len(), listed.len(), "{listed:?}");
        assert_eq!(listed.first().map(String::as_str), Some("Scarlett"), "a saved name still opens the device it did");
    }

    /// A further output is kept by name: of two devices of one name, by the one that means it.
    #[test]
    fn the_name_a_device_is_kept_by_finds_it_again() {
        let list = [known("wasapi:a", &[("USB Audio", "a")]), known("wasapi:b", &[("USB Audio", "b")])];
        for device in &list {
            assert_eq!(listed_as(&list, &saved_name(&list, device)).map(|d| &d.id), Some(&device.id));
        }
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
            for (saved, (own_name, id)) in names(&devices).iter().zip(devices) {
                assert!(own_name != "USB Audio (b)" || saved == own_name, "a name of its own stays: {saved}");
                for gone in 0..8 {
                    let left: Vec<_> = devices.into_iter().enumerate().filter(|(i, _)| gone & (1 << i) == 0).map(|(_, d)| d).collect();
                    let opened = find_saved(saved, left.iter(), |d| Some(ident_of(**d))).map(|d| d.1);
                    if left.iter().any(|d| d.1 == id) {
                        assert_eq!(opened, Some(id), "{saved} of {left:?}");
                    }
                    let infos: Vec<DeviceInfo> = left.iter().map(|d| known(d.1, &[*d])).collect();
                    assert_eq!(listed_as(&infos, saved).map(|d| d.id.as_str()), opened, "{saved} of {left:?}");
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
        // PipeWire's stand-ins for the default can be another interface each way.
        assert!(one("PipeWire", "alsa_output.usb-X", cpal::InterfaceType::Usb));
        for stand_in in ["output_default", "input_default", "sink_default"] {
            assert!(!one("PipeWire", stand_in, cpal::InterfaceType::Unknown), "{stand_in}");
        }
        // Every JACK stream opens on the same device, whatever it is wired to.
        assert!(!one("JACK", "output", cpal::InterfaceType::Unknown));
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

    /// Saved with the number of its card, which is not in the id it is listed under. ALSA can list
    /// it by the card's id as well: that is the same device.
    #[test]
    fn a_device_saved_by_name_with_its_card_number_becomes_its_id() {
        let id = "alsa:hw:CARD=USB,DEV=0";
        let twice = known(id, &[("Scarlett", "hw:CARD=USB,DEV=0"), ("Scarlett", "hw:CARD=0,DEV=0")]);
        let systems =
            [system("alsa", "ALSA", true, vec![known("alsa:sysdefault:CARD=USB", &[("Scarlett", "sysdefault:CARD=USB")]), twice], Vec::new())];
        for saved in ["Scarlett (hw:CARD=0,DEV=0)", "Scarlett (hw:CARD=USB,DEV=0)"] {
            let cfg = AudioConfig { system: Some("ALSA".into()), output: Some(saved.into()), ..Default::default() };
            assert_eq!(cfg.with_ids(&systems).output.as_deref(), Some(id), "{saved}");
        }
    }

    /// Two devices of one name: the window says which one is open, not which one was chosen.
    #[test]
    fn the_open_device_is_told_from_another_of_its_name() {
        let device = |id: &str, detail: &str| DeviceInfo { detail: detail.into(), ..info(id, "USB Audio", &[]) };
        let alone = DeviceInfo { detail: "2 ch".into(), ..info("alsa:c", "Speakers", &[]) };
        let systems = [system("alsa", "ALSA", true, vec![device("alsa:a", "2 ch · a"), device("alsa:b", "2 ch · b"), alone], Vec::new())];
        let open = |id: &str, name: &str| open_name(&systems, "ALSA", true, id, name);
        assert_ne!(open("alsa:a", "USB Audio"), open("alsa:b", "USB Audio"));
        assert_eq!(open("alsa:c", "Speakers"), "Speakers", "no other one has its name");
        assert_eq!(open("alsa:gone", "USB Audio"), "USB Audio", "not in a list that is older than the stream");
        // PipeWire: the stream has the name of the output it records, and the default an alias.
        let alias = DeviceInfo { offered: false, ..info("pipewire:input_default", "default_input", &[]) };
        let inputs = vec![alias, info("pipewire:sink", "Monitor of Speakers", &[])];
        let systems = [system("pipewire", "PipeWire", true, Vec::new(), inputs)];
        let open = |id: &str, name: &str| open_name(&systems, "PipeWire", false, id, name);
        assert_eq!(open("pipewire:sink", "Speakers"), "Monitor of Speakers");
        assert_eq!(open("pipewire:input_default", "System default"), "System default");
    }

    /// A device as a listing describes it, for the tests of systems that list only while idle.
    fn listed(name: &str, max_channels: u16) -> DeviceInfo {
        DeviceInfo {
            name: name.into(),
            id: name.into(),
            detail: String::new(),
            known_as: Vec::new(),
            offered: true,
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
        assert!(systems.iter().all(|s| !s.name.is_empty() && !s.id.is_empty()));
        assert!(systems.iter().filter(|s| s.is_default).count() <= 1 && systems.iter().filter(|s| s.is_default_input).count() <= 1);
        // The default system is one "Default" opens something on.
        assert!(systems.iter().all(|s| (!s.is_default || s.output_route)
            && (!s.is_default_input || s.input_route)
            && (!s.output_route || s.has_output)
            && (!s.input_route || s.has_input)));
        // Device ids are what the config holds: unique within a list.
        for list in systems.iter().flat_map(|s| [&s.outputs, &s.inputs]) {
            let mut ids: Vec<&str> = list.iter().map(|d| d.id.as_str()).collect();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), list.len());
        }
    }
}
