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
pub(crate) const FORMATS: [cpal::SampleFormat; 3] = [cpal::SampleFormat::F32, cpal::SampleFormat::I32, cpal::SampleFormat::I16];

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
    /// `opened` is the system the output opened on with this choice, empty for none.
    #[must_use]
    pub fn kept_with_its_system(self, before: &AudioConfig, opened: &str) -> AudioConfig {
        use crate::host::{Direction, host_key, kept_device, pick};
        let choice = self.clone();
        // Only what was chosen now: the name of the other direction may mean another interface by now.
        let device = |direction| {
            let chosen = choice.device_for(direction);
            if chosen == before.device_for(direction) { chosen.map(str::to_string) } else { kept_device(direction, &choice) }
        };
        let by_id = |kept: AudioConfig| AudioConfig { output: device(Direction::Output), input: device(Direction::Input), ..kept };
        let Some(forced) = crate::host::forced_host() else { return by_id(self) };
        // The open output is the best witness: an ASIO driver in use hides the others.
        let opened = host_key(opened);
        let serving = |direction| match direction {
            Direction::Output if opened.is_some() => opened.clone(),
            _ => pick(&choice, direction).map(|host| host.id().to_string()),
        };
        by_id(self.kept_with(before, &forced, |direction| serving(direction).as_deref() == Some(forced.as_str())))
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

/// The device among `devices` that `want`, an id or a name, means. Two JACK interfaces can be
/// listed under one name: it means neither, as when a stream opens.
pub fn listed_as<'a>(devices: &'a [DeviceInfo], want: &str) -> Option<&'a DeviceInfo> {
    let ambiguous = |d: &DeviceInfo| d.id.starts_with(crate::host::JACK_PORTS) && devices.iter().filter(|x| x.name == d.name).count() > 1;
    devices.iter().find(|d| d.id == want).or_else(|| devices.iter().find(|d| d.name == want && !ambiguous(d)))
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
    pub is_default: bool,
    /// Whether a picker offers it. The others do the same as an offered one, but Default or a name
    /// saved before devices had ids opens them (ALSA's `default` and `sysdefault`).
    pub offered: bool,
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

/// What the settings window needs to know about a listed device. Only formats the streams can
/// convert count towards its channels, rates and buffer range.
fn describe(listed: crate::host::Listed, default_id: Option<&str>) -> DeviceInfo {
    let ranges: Vec<&cpal::SupportedStreamConfigRange> = listed.ranges.iter().filter(|c| format_rank(c.sample_format()).is_some()).collect();
    let max_channels = ranges.iter().map(|c| c.channels()).max().unwrap_or(0);
    let sample_rates = STANDARD_RATES.iter().copied().filter(|r| ranges.iter().any(|c| c.contains_rate(*r))).collect();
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
        id: listed.id,
        name: listed.name,
        detail: listed.detail,
        max_channels,
        sample_rates,
        buffer_min,
        buffer_max,
    }
}

/// Every audio system this build can open on this machine, with its devices, in the automatic
/// order. Enumerating can take a moment (some systems probe each device): call it when the
/// settings window opens, not every frame.
pub fn audio_systems() -> Vec<AudioSystem> {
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
            Some(AudioSystem {
                id: id.to_string(),
                name: id.name().to_string(),
                is_default: false,
                is_default_input: false,
                has_output: crate::host::has_default(&host, Direction::Output, false),
                output_route: crate::host::has_default(&host, Direction::Output, true),
                has_input: crate::host::has_default(&host, Direction::Input, false),
                input_route: crate::host::has_default(&host, Direction::Input, true),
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

/// The audio system to open an output (or input) stream on: the one the command line forced,
/// else the chosen one, else the first of the automatic order, in each case one that has a
/// device for that direction (see [`crate::host`]). With no such system, the platform's own.
pub(crate) fn host(cfg: &AudioConfig, output: bool) -> cpal::Host {
    let direction = if output { crate::host::Direction::Output } else { crate::host::Direction::Input };
    crate::host::pick(cfg, direction).unwrap_or_else(cpal::default_host)
}

/// The chosen output (or input) device of `host`, else its default device. `want` is a device id;
/// a name, as preferences written before devices had ids hold, finds the device too.
pub(crate) fn device(host: &cpal::Host, want: Option<&str>, output: bool) -> Option<cpal::Device> {
    // A JACK port group is no device: the stream opens on the default and is wired afterwards.
    if let Some(want) = want.filter(|w| !w.starts_with(crate::host::JACK_PORTS)) {
        let id = want.parse::<cpal::DeviceId>().ok();
        // An id finds any device of the host: a microphone is no output.
        let fits = |d: &cpal::Device| if output { d.supports_output() } else { d.supports_input() };
        // As it is listed first: cpal does not know ALSA's `sysdefault:CARD=USB` by its own id, nor
        // a card's `hw` by the id of the card.
        let listed = || host.devices().ok()?.find(|d| device_id(d).as_deref() == Some(want) && fits(d));
        let by_id = id.as_ref().and_then(|id| listed().or_else(|| host.device_by_id(id).filter(fits)));
        let found = by_id.or_else(|| {
            if output { host.output_devices().ok() } else { host.input_devices().ok() }
                .and_then(|mut ds| ds.find(|d| d.description().is_ok_and(|description| description.name() == want)))
        });
        if found.is_some() {
            return found;
        }
        // A device remembered for another system (the command line or the automatic order chose
        // this one) is not worth a warning.
        if id.is_some_and(|id| id.host() != host.id()) {
            log::debug!("audio device `{want}` belongs to another audio system than {}; using the default", host.id().name());
        } else {
            log::warn!("audio device `{want}` is not available; using the default");
        }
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
        let d = info("x", "x", &[range(2, 48_000, 48_000, cpal::SampleFormat::F32)]);
        assert_eq!((d.buffer_min, d.buffer_max), (Some(64), Some(1024)));
        assert_eq!(d.buffer_sizes(), [64, 128, 256, 512, 1024]);
        let open = DeviceInfo { buffer_min: None, buffer_max: None, ..d };
        assert_eq!(open.buffer_sizes().len(), STANDARD_BUFFERS.len());
    }

    /// A listed device with these configurations, described for the settings window.
    fn info(id: &str, name: &str, ranges: &[cpal::SupportedStreamConfigRange]) -> DeviceInfo {
        describe(
            crate::host::Listed { id: id.into(), name: name.into(), detail: String::new(), ranges: ranges.to_vec(), offered: true },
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
        // I24 is not converted: its wider channel count, rates and buffer range do not count.
        let wide_i24 = cpal::SupportedStreamConfigRange::new(
            8,
            44_100,
            192_000,
            cpal::SupportedBufferSize::Range { min: 16, max: 8192 },
            cpal::SampleFormat::I24,
        );
        let d = info(
            "alsa:hw:CARD=0,DEV=0",
            "Interface",
            &[wide_i24, range(2, 44_100, 48_000, cpal::SampleFormat::I32), range(1, 96_000, 96_000, cpal::SampleFormat::I16)],
        );
        assert_eq!((d.id.as_str(), d.name.as_str(), d.is_default), ("alsa:hw:CARD=0,DEV=0", "Interface", false));
        assert_eq!((d.max_channels, d.sample_rates.as_slice()), (2, &[44_100, 48_000, 96_000][..]));
        assert_eq!((d.buffer_min, d.buffer_max), (Some(64), Some(1024)));
        // A device with no format the streams convert is still listed, with nothing to choose.
        let i24_only = info("alsa:hw:CARD=1,DEV=0", "Odd", &[wide_i24]);
        assert_eq!((i24_only.max_channels, i24_only.sample_rates.len(), i24_only.buffer_min), (0, 0, None));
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
        assert_eq!(d.buffer_sizes(), [128]);
        assert!(at(96).buffer_sizes().is_empty(), "not a size the list has: only the device default is left");
        let systems = [system("jack", "JACK", true, vec![d], Vec::new())];
        let chosen = AudioConfig { system: Some("jack".into()), output: Some(id.clone()), ..Default::default() };
        assert_eq!(chosen.with_ids(&systems), chosen);
    }

    /// With ALSA saved and `--audio-host jack`, a JACK interface applied in the window was kept
    /// with ALSA: the next run opened the ALSA default and the choice was lost.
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
            assert_eq!(device(&h, Some(missing), true).as_ref().and_then(device_id), default, "{missing}");
        }
    }

    #[test]
    fn enumeration_does_not_fail() {
        let systems = audio_systems();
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
