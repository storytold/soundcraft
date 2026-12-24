//! Which hardware the JACK host's streams are wired to.
//!
//! JACK has no devices: cpal makes one client per stream and connects it to `system:capture_*` /
//! `system:playback_*`. With a JACK server that is the interface the server runs on. With
//! PipeWire's JACK library, `system` is whatever the desktop's default source and sink are, which
//! may well be a webcam microphone next to the speakers. So the Playback Engine dialog lists the
//! physical ports grouped by their client (one group per interface) and, when one is chosen, the
//! stream opens with as many channels as the interface has ports and its ports are rewired to it
//! afterwards. A rewiring that fails part-way is undone and reported: the caller does not go on
//! with a stream that is not on the chosen interface.
//!
//! **Channel mapping.** Channel 1 of the stream goes to (or comes from) the interface's first
//! port, channel 2 its second, and so on. The stream's side is certain: cpal numbers its ports, and
//! they are sorted by that number ([`channel_index`]). "First" on the interface's side is the order
//! the server lists its ports in, which is the one cpal and patchbays go by (`playback_1`,
//! `playback_2`, … or `playback_FL`, `playback_FR`). JACK promises no order and gives ports no
//! channel number, and their names follow no rule, so there is nothing firmer to sort them by.

use super::{Direction, JACK_PORTS, Listed, tidy_group};
use jack::{Client, ClientOptions, PortFlags};

/// A connection: the port audio comes out of, then the port it goes into.
type Wire = (String, String);

fn client() -> Result<Client, String> {
    if jack_sys::library().is_err() {
        return Err("the JACK library (libjack) was not found".into());
    }
    Client::new("soundcraft-patchbay", ClientOptions::NO_START_SERVER).map(|(c, _)| c).map_err(|e| e.to_string())
}

/// The physical audio ports a stream of `direction` can be wired to, in the server's order.
fn hardware_ports(client: &Client, direction: Direction) -> Vec<String> {
    let flags = match direction {
        Direction::Input => PortFlags::IS_PHYSICAL | PortFlags::IS_OUTPUT,
        Direction::Output => PortFlags::IS_PHYSICAL | PortFlags::IS_INPUT,
    };
    // Monitor ports replay an output: recording one into the mix is a feedback loop.
    client.ports(None, Some("audio"), flags).into_iter().filter(|p| !p.contains(":monitor_")).collect()
}

fn group_of(port: &str) -> &str {
    port.rsplit_once(':').map_or(port, |(group, _)| group)
}

/// The interfaces `ports` belong to, in the order they first appear, each with its number of
/// ports. A port the server lists twice counts once.
fn grouped(ports: &[String]) -> Vec<(&str, usize)> {
    let mut out: Vec<(&str, usize)> = Vec::new();
    for (n, port) in ports.iter().enumerate() {
        if ports.iter().take(n).any(|earlier| earlier == port) {
            continue;
        }
        let group = group_of(port);
        match out.iter_mut().find(|(g, _)| *g == group) {
            Some((_, count)) => *count += 1,
            None => out.push((group, 1)),
        }
    }
    out
}

/// One entry per interface: the groups of physical ports.
pub(super) fn groups(direction: Direction) -> Vec<Listed> {
    let Ok(client) = client() else { return Vec::new() };
    let ports = hardware_ports(&client, direction);
    let (rate, buffer) = (client.sample_rate(), client.buffer_size());
    grouped(&ports)
        .into_iter()
        .map(|(group, n)| Listed {
            id: format!("{JACK_PORTS}{group}"),
            name: tidy_group(group),
            detail: format!("{n} ch"),
            ranges: vec![server_config(n, rate, buffer)],
            offered: true,
            known_as: Vec::new(),
        })
        .collect()
}

/// What an interface of `ports` ports can be opened with: the server's rate and buffer size, which
/// all its clients share, and nothing else.
pub(crate) fn server_config(ports: usize, rate: u32, buffer: u32) -> cpal::SupportedStreamConfigRange {
    let channels = u16::try_from(ports).unwrap_or(u16::MAX);
    let size = cpal::SupportedBufferSize::Range { min: buffer, max: buffer };
    cpal::SupportedStreamConfigRange::new(channels, rate, rate, size, cpal::SampleFormat::F32)
}

/// The id of the interface listed as `name` now, if exactly one is: of two there is no telling
/// which was meant.
pub(super) fn id_of(direction: Direction, name: &str) -> Option<String> {
    let client = client().ok()?;
    id_among(&hardware_ports(&client, direction), name)
}

fn id_among(ports: &[String], name: &str) -> Option<String> {
    let ports = grouped(ports);
    let mut named = ports.iter().filter(|(group, _)| tidy_group(group) == name);
    let (group, _) = named.next()?;
    named.next().is_none().then(|| format!("{JACK_PORTS}{group}"))
}

/// How many ports the group `id` names has now; `None` when it has none (the interface is
/// unplugged) or `id` names no group.
pub(super) fn port_count(direction: Direction, id: &str) -> Option<usize> {
    let group = id.strip_prefix(JACK_PORTS)?;
    let client = client().ok()?;
    let ports = hardware_ports(&client, direction);
    grouped(&ports).into_iter().find(|(g, _)| *g == group).map(|(_, n)| n)
}

/// How many ports cpal finds to connect a new stream of `direction` to: with none the stream
/// opens and stays unconnected. The question is the one cpal asks: PipeWire's JACK
/// library answers it with the ports of the desktop's default device, though a list of all ports
/// has none of that name.
pub(super) fn default_ports(direction: Direction) -> usize {
    client().map_or(0, |client| default_port_names(&client, direction).len())
}

fn default_port_names(client: &Client, direction: Direction) -> Vec<String> {
    let pattern = match direction {
        Direction::Input => "system:capture_.*",
        Direction::Output => "system:playback_.*",
    };
    client.ports(Some(pattern), None, PortFlags::empty())
}

/// The channel a stream port carries: cpal names them `in_0`, `in_1`, … / `out_0`, `out_1`, ….
/// A name without a number sorts last.
fn channel_index(port: &str) -> u32 {
    port.rsplit_once('_').and_then(|(_, n)| n.parse().ok()).unwrap_or(u32::MAX)
}

/// The connections that put the stream's ports (`mine`) on the ports of `group` among
/// `hardware`. The stream's channels, in the order of their number (the server need not list
/// them that way), pair up with the group's ports in the server's order. The stream was opened
/// as wide as the group was then (an output no wider than the mix): if the group has changed
/// since, pairing would leave a channel of the mix unplayed or an input unrecorded, so it is an
/// error and the caller opens the stream again. An output may leave ports of the group unused.
fn plan(direction: Direction, mine: &[String], hardware: &[String], group: &str) -> Result<Vec<Wire>, String> {
    let mut of_group: Vec<&String> = Vec::new();
    for port in hardware.iter().filter(|p| group_of(p) == group) {
        if !of_group.contains(&port) {
            of_group.push(port);
        }
    }
    if of_group.is_empty() {
        return Err(format!("'{group}' has no ports now"));
    }
    if mine.is_empty() {
        return Err("the stream's JACK ports were not found".into());
    }
    let (channels, ports) = (mine.len(), of_group.len());
    let fits = match direction {
        Direction::Output => ports >= channels,
        Direction::Input => ports == channels,
    };
    if !fits {
        return Err(format!("'{group}' has {ports} ports now and the stream was opened with {channels} channels"));
    }
    let mut mine: Vec<&String> = mine.iter().collect();
    mine.sort_by_key(|port| channel_index(port));
    Ok(mine.into_iter().zip(of_group).map(|(port, hw)| wire(direction, port, hw)).collect())
}

/// The connection between the stream's `port` and `other`, in the direction the audio flows.
fn wire(direction: Direction, port: &str, other: &str) -> Wire {
    match direction {
        Direction::Input => (other.to_string(), port.to_string()),
        Direction::Output => (port.to_string(), other.to_string()),
    }
}

/// What rewiring needs from the JACK server.
trait Patchbay {
    /// Connect `from` to `to`: `Ok(false)` when they already were connected.
    fn connect(&mut self, from: &str, to: &str) -> Result<bool, String>;
    /// Disconnect `from` from `to`: false when they were not connected, or when it failed
    /// ([`Self::connected`] tells which).
    fn disconnect(&mut self, from: &str, to: &str) -> bool;
    /// Whether the server says `from` is connected to `to` now. JACK documents this call for the
    /// caller's own ports. jackd 1.9.22 and PipeWire 1.6 answer it for any port (checked); a
    /// server that does not says no to everything (see [`rewire`]).
    fn connected(&self, from: &str, to: &str) -> bool;
}

impl Patchbay for Client {
    fn connect(&mut self, from: &str, to: &str) -> Result<bool, String> {
        match self.connect_ports_by_name(from, to) {
            Ok(()) => Ok(true),
            Err(jack::Error::PortAlreadyConnected(..)) => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }

    fn disconnect(&mut self, from: &str, to: &str) -> bool {
        self.disconnect_ports_by_name(from, to).is_ok()
    }

    fn connected(&self, from: &str, to: &str) -> bool {
        // A port that is gone has no connections.
        self.port_by_name(from).is_some_and(|port| port.is_connected_to(to).unwrap_or(false))
    }
}

/// Why a rewiring failed, and what its undo could not put right.
#[derive(Debug, PartialEq)]
struct Failed {
    cause: String,
    /// New connections the undo could not take down.
    stuck: Vec<Wire>,
    /// Old connections the undo could not put back.
    lost: Vec<Wire>,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.cause)?;
        if self.stuck.is_empty() && self.lost.is_empty() {
            return f.write_str("; its previous connections were put back");
        }
        let list = |wires: &[Wire]| wires.iter().map(|w| format!("{} from {}", w.1, w.0)).collect::<Vec<_>>().join(", ");
        f.write_str("; the stream may be partly wired:")?;
        if !self.stuck.is_empty() {
            write!(f, " could not disconnect {}", list(&self.stuck))?;
        }
        if !self.lost.is_empty() {
            let and = if self.stuck.is_empty() { "" } else { ";" };
            write!(f, "{and} could not reconnect {}", list(&self.lost))?;
        }
        Ok(())
    }
}

/// Replace the stream's connections with `wanted`. `possible` is every connection the stream's
/// ports could be in now; the ones that are there are taken down and remembered. An old connection
/// that will not come down fails the rewiring: left alone, the stream would play to (or record
/// from) the old interface and the new one at once. So does a wanted one that cannot be made (a
/// port went away since it was listed). Either way the ones made so far are taken down and the
/// remembered ones put back. The error says whether that undo was whole: what it could not take
/// down or put back is named, and the stream may then be partly wired.
fn rewire(bay: &mut impl Patchbay, possible: &[Wire], wanted: &[Wire]) -> Result<(), Failed> {
    // Ask first, rather than after each refused disconnect: a question that follows a disconnect,
    // even a refused one, waits for jackd's next cycles (about 8 ms measured at 256 frames), which
    // over every pair of a large interface adds up to seconds. When the server reports no
    // connection at all (cpal connects each new stream, so there should be some) it may not answer
    // for another client's ports: then each one is tried, and a refusal can only be read as "was
    // not connected".
    let answers = possible.iter().any(|w| bay.connected(&w.0, &w.1));
    let mut removed: Vec<&Wire> = Vec::new();
    for w in possible.iter().filter(|w| !wanted.contains(w)) {
        if answers && !bay.connected(&w.0, &w.1) {
            continue;
        }
        if bay.disconnect(&w.0, &w.1) {
            removed.push(w);
        } else if answers && bay.connected(&w.0, &w.1) {
            let lost = put_back(bay, removed);
            return Err(Failed { cause: format!("could not disconnect {} from {}", w.1, w.0), stuck: Vec::new(), lost });
        }
    }
    let mut made: Vec<&Wire> = Vec::new();
    for w in wanted {
        match bay.connect(&w.0, &w.1) {
            Ok(true) => made.push(w),
            // It was wired like this already: nothing to undo.
            Ok(false) => {}
            Err(e) => {
                // These were made a moment ago: one that will not come down is still there.
                let stuck = made.into_iter().filter(|m| !bay.disconnect(&m.0, &m.1)).cloned().collect();
                let lost = put_back(bay, removed);
                return Err(Failed { cause: format!("connecting {} to {}: {e}", w.0, w.1), stuck, lost });
            }
        }
    }
    Ok(())
}

/// Make sure this process's new input stream, opened on Default, is connected. cpal connects it while
/// it builds the stream, but asks for the ports only once and does not say when it was told of
/// none: the stream would record silence. Finding none was seen once on PipeWire with the ports
/// there, so it is only believed when it stays.
pub(super) fn connect_default_input() -> Result<(), String> {
    let mut left = 5;
    loop {
        let done = client().and_then(|mut client| {
            let mine = own_ports(Direction::Input, std::process::id(), &client.ports(None, Some("audio"), PortFlags::IS_INPUT))?;
            let wanted = plan_default(mine.clone(), &default_port_names(&client, Direction::Input))?;
            replace_connections(&mut client, Direction::Input, &mine, &wanted)
        });
        left -= 1;
        if done.is_ok() || left == 0 {
            return done;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// The connections cpal makes for an input stream on Default: its ports (`mine`) on the `system`
/// ones, first to first. A surplus on either side is left alone, except for a mono stream and a
/// default with one port: the recorder opens the one for the other.
fn plan_default(mut mine: Vec<String>, system: &[String]) -> Result<Vec<Wire>, String> {
    if system.is_empty() {
        return Err("there is no default input, so this would record silence. Choose an input in Setup › Playback Engine".into());
    }
    if mine.is_empty() {
        return Err("the stream's JACK ports were not found".into());
    }
    // The stream was made for another default than the one there is now. In mono it would leave
    // the other inputs out; with more channels than one, all but the first would be silent.
    if (mine.len() == 1) != (system.len() == 1) {
        return Err("the default input changed while it was being opened. Try again".into());
    }
    mine.sort_by_key(|port| channel_index(port));
    Ok(mine.iter().zip(system).map(|(port, hw)| wire(Direction::Input, port, hw)).collect())
}

/// Connect `removed` again; returns the ones that could not be.
fn put_back(bay: &mut impl Patchbay, removed: Vec<&Wire>) -> Vec<Wire> {
    removed.into_iter().filter(|r| bay.connect(&r.0, &r.1).is_err()).cloned().collect()
}

/// The ports of this process's stream of `direction` among `ports`. cpal names its clients after
/// the process (`cpal_client_<pid>_in` / `_out`), and the server renames a second one of the same
/// name (`…_out-01`). With two there is no telling which was opened last: wiring the one that has
/// the plain name could move a stream that plays already, so that is an error.
fn own_ports(direction: Direction, process: u32, ports: &[String]) -> Result<Vec<String>, String> {
    let client = match direction {
        Direction::Input => format!("cpal_client_{process}_in"),
        Direction::Output => format!("cpal_client_{process}_out"),
    };
    let (ours, renamed) = (format!("{client}:"), format!("{client}-"));
    if ports.iter().any(|port| port.starts_with(&renamed)) {
        return Err("another JACK stream of this program is open, and the two cannot be told apart".into());
    }
    Ok(ports.iter().filter(|port| port.starts_with(&ours)).cloned().collect())
}

/// Wire this process's stream of `direction` to the port group `id` names, replacing whatever it
/// was connected to. The error says whether the stream got its previous connections back.
pub(super) fn patch(direction: Direction, id: &str) -> Result<(), String> {
    let Some(group) = id.strip_prefix(JACK_PORTS) else { return Ok(()) };
    let mut client = client()?;
    let flags = match direction {
        Direction::Input => PortFlags::IS_INPUT,
        Direction::Output => PortFlags::IS_OUTPUT,
    };
    let mine = own_ports(direction, std::process::id(), &client.ports(None, Some("audio"), flags))?;
    let wanted = plan(direction, &mine, &hardware_ports(&client, direction), group)?;
    replace_connections(&mut client, direction, &mine, &wanted)
}

/// Put the stream's ports (`mine`) on `wanted` and on nothing else (see [`rewire`]).
fn replace_connections(client: &mut Client, direction: Direction, mine: &[String], wanted: &[Wire]) -> Result<(), String> {
    let partners = match direction {
        Direction::Input => client.ports(None, Some("audio"), PortFlags::IS_OUTPUT),
        Direction::Output => client.ports(None, Some("audio"), PortFlags::IS_INPUT),
    };
    let possible: Vec<Wire> = mine.iter().flat_map(|port| partners.iter().map(move |other| wire(direction, port, other))).collect();
    rewire(client, &possible, wanted).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    fn wires(v: &[(&str, &str)]) -> Vec<Wire> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn groups_are_named_once_and_ports_split_at_the_last_colon() {
        assert_eq!(tidy_group("Scarlett 2i2 3rd Gen Direct Scarlett 2i2 USB"), "Scarlett 2i2 3rd Gen Direct USB");
        assert_eq!(tidy_group("system"), "system");
        assert_eq!(group_of("Built-in Audio: Analog Stereo:capture_FL"), "Built-in Audio: Analog Stereo");
        assert_eq!(group_of("odd"), "odd");
    }

    /// cpal was told of no system ports, or of the first only, and the input would record silence;
    /// or the default changed since, and it would record the old one too.
    #[test]
    fn a_default_input_is_on_the_default_ports_and_nothing_else() {
        let (mine, system) = (names(&["c:in_1", "c:in_0", "c:in_2"]), names(&["new:capture_1", "new:capture_2"]));
        let all = [("new:capture_1", "c:in_0"), ("new:capture_2", "c:in_1")];
        let wanted = plan_default(mine.clone(), &system).unwrap();
        let possible: Vec<Wire> =
            mine.iter().flat_map(|m| ["old:capture_1", "new:capture_1", "new:capture_2"].map(|p| (p.to_string(), m.clone()))).collect();
        for before in [&all[..0], &all[..1], &all[..], &[("old:capture_1", "c:in_0")]] {
            let mut graph = Graph::new(before, &[]);
            assert_eq!(rewire(&mut graph, &possible, &wanted), Ok(()));
            assert_eq!(graph.sorted(), wires(&all));
        }
        // Nothing to connect: no input, rather than silence.
        assert!(plan_default(mine.clone(), &[]).is_err());
        // The default became another interface after the stream was made for it.
        assert!(plan_default(mine.clone(), &system[..1]).is_err());
        assert!(plan_default(mine[..1].to_vec(), &system).is_err());
        assert_eq!(plan_default(mine[..1].to_vec(), &system[..1]).map(|wires| wires.len()), Ok(1));
    }

    /// What PipeWire's JACK library lists on a laptop with a USB interface.
    const CAPTURE: [&str; 5] = [
        "Built-in Audio Analog Stereo:capture_FL",
        "Built-in Audio Analog Stereo:capture_FR",
        "Scarlett 2i2 USB:capture_FL",
        "Scarlett 2i2 USB:capture_FR",
        "Webcam: Mono:capture_MONO",
    ];

    #[test]
    fn physical_ports_are_grouped_by_interface() {
        assert_eq!(grouped(&names(&CAPTURE)), [("Built-in Audio Analog Stereo", 2), ("Scarlett 2i2 USB", 2), ("Webcam: Mono", 1)]);
        // A JACK server: one interface.
        assert_eq!(grouped(&names(&["system:playback_1", "system:playback_2"])), [("system", 2)]);
        // Groups keep the order of their first port; a port listed twice counts once.
        let mixed = names(&["b:1", "a:1", "b:2", "b:1", "a:1"]);
        assert_eq!(grouped(&mixed), [("b", 2), ("a", 1)]);
        assert!(grouped(&[]).is_empty());
    }

    /// `setup.hardware` takes the name a device is listed under: on JACK it played on the default.
    #[test]
    fn an_interface_is_found_by_the_name_it_is_listed_under() {
        let ports = names(&["Webcam: Mono:capture_MONO", "Scarlett 2i2 Direct Scarlett 2i2 USB:capture_FL"]);
        assert_eq!(id_among(&ports, "Scarlett 2i2 Direct USB").as_deref(), Some("jack-ports:Scarlett 2i2 Direct Scarlett 2i2 USB"));
        assert_eq!(id_among(&ports, "Scarlett"), None);
        assert_eq!(id_among(&names(&["Foo Foo:capture_1", "Foo:capture_1"]), "Foo"), None, "two are listed as this");
    }

    #[test]
    fn channels_pair_up_in_order_and_extra_ones_stay_unconnected() {
        let hardware = names(&CAPTURE);
        let mine = names(&["cpal_client_1_in:in_0", "cpal_client_1_in:in_1"]);
        assert_eq!(
            plan(Direction::Input, &mine, &hardware, "Scarlett 2i2 USB").unwrap(),
            wires(&[("Scarlett 2i2 USB:capture_FL", "cpal_client_1_in:in_0"), ("Scarlett 2i2 USB:capture_FR", "cpal_client_1_in:in_1")])
        );
        // The interface has another number of inputs than when the stream was opened for it:
        // some would go unrecorded, or stream channels would stay silent.
        assert_eq!(
            plan(Direction::Input, &mine, &hardware, "Webcam: Mono").unwrap_err(),
            "'Webcam: Mono' has 1 ports now and the stream was opened with 2 channels"
        );
        let four = names(&["usb:capture_1", "usb:capture_2", "usb:capture_3", "usb:capture_4"]);
        assert_eq!(plan(Direction::Input, &mine, &four, "usb").unwrap_err(), "'usb' has 4 ports now and the stream was opened with 2 channels");
        // An output that lost a port would drop a channel of the mix.
        let stereo = names(&["cpal_client_1_out:out_0", "cpal_client_1_out:out_1"]);
        assert!(plan(Direction::Output, &stereo, &names(&["usb:playback_1"]), "usb").is_err());
        // More hardware ports than the stream has, and the audio flows the other way.
        let playback = names(&["system:playback_1", "system:playback_2", "system:playback_3", "system:playback_1"]);
        let out = names(&["cpal_client_1_out:out_0", "cpal_client_1_out:out_1"]);
        assert_eq!(
            plan(Direction::Output, &out, &playback, "system").unwrap(),
            wires(&[("cpal_client_1_out:out_0", "system:playback_1"), ("cpal_client_1_out:out_1", "system:playback_2")])
        );
        // The interface was unplugged since it was chosen, or the stream is gone.
        assert_eq!(plan(Direction::Input, &mine, &hardware, "Gone").unwrap_err(), "'Gone' has no ports now");
        assert!(plan(Direction::Input, &mine, &[], "Scarlett 2i2 USB").is_err());
        assert_eq!(plan(Direction::Input, &[], &hardware, "Scarlett 2i2 USB").unwrap_err(), "the stream's JACK ports were not found");
    }

    /// JACK promises no order for the ports it lists. Whatever order the stream's own come in,
    /// channel 1 plays on (and records from) the interface's first port. By name, `out_10` would
    /// come before `out_2`.
    #[test]
    fn channels_pair_by_number_however_the_server_lists_the_streams_ports() {
        let out = names(&["me:out_10", "me:out_2", "me:out_0"]);
        assert_eq!(
            plan(Direction::Output, &out, &names(&["usb:playback_1", "usb:playback_2", "usb:playback_3"]), "usb").unwrap(),
            wires(&[("me:out_0", "usb:playback_1"), ("me:out_2", "usb:playback_2"), ("me:out_10", "usb:playback_3")])
        );
        // Two interfaces' ports mixed in the list: each interface's keep the server's order.
        let hardware = names(&["usb:capture_FL", "mic:capture_MONO", "usb:capture_FR"]);
        assert_eq!(
            plan(Direction::Input, &names(&["me:in_1", "me:in_0"]), &hardware, "usb").unwrap(),
            wires(&[("usb:capture_FL", "me:in_0"), ("usb:capture_FR", "me:in_1")])
        );
    }

    /// A second player in the process: its client is renamed, and the plain name is the first
    /// one's. Wiring by that name moved the first player's sound.
    #[test]
    fn a_stream_is_not_wired_while_another_of_the_process_is_open() {
        let one = names(&["cpal_client_12_out:out_0", "cpal_client_12_out:out_1", "cpal_client_123_out-01:out_0", "browser:out_0"]);
        assert_eq!(own_ports(Direction::Output, 12, &one).unwrap(), names(&["cpal_client_12_out:out_0", "cpal_client_12_out:out_1"]));
        for renamed in ["cpal_client_12_out-01:out_0", "cpal_client_12_out-237:out_0"] {
            let two: Vec<String> = one.iter().cloned().chain([renamed.to_string()]).collect();
            assert!(own_ports(Direction::Output, 12, &two).is_err(), "{renamed}");
            // Playback and recording are different clients.
            assert!(own_ports(Direction::Input, 12, &two).unwrap().is_empty());
        }
    }

    /// A JACK graph: what is connected, and ports that refuse connections (they went away).
    struct Graph {
        connected: Vec<Wire>,
        broken: Vec<&'static str>,
        /// Disconnects of connections that were not there.
        wasted: usize,
        /// Whether the server says what other clients' ports are connected to.
        answers: bool,
    }

    impl Graph {
        fn new(connected: &[(&str, &str)], broken: &[&'static str]) -> Graph {
            Graph { connected: wires(connected), broken: broken.to_vec(), wasted: 0, answers: true }
        }

        fn sorted(mut self) -> Vec<Wire> {
            self.connected.sort();
            self.connected
        }
    }

    impl Patchbay for Graph {
        fn connect(&mut self, from: &str, to: &str) -> Result<bool, String> {
            if self.broken.contains(&from) || self.broken.contains(&to) {
                return Err("no such port".into());
            }
            let w = (from.to_string(), to.to_string());
            if self.connected.contains(&w) {
                return Ok(false);
            }
            self.connected.push(w);
            Ok(true)
        }

        fn disconnect(&mut self, from: &str, to: &str) -> bool {
            let before = self.connected.len();
            self.connected.retain(|w| !(w.0 == from && w.1 == to));
            let was = self.connected.len() != before;
            self.wasted += usize::from(!was);
            was
        }

        fn connected(&self, from: &str, to: &str) -> bool {
            self.answers && self.connected.iter().any(|w| w.0 == from && w.1 == to)
        }
    }

    /// A graph where nothing can be disconnected from `sink`.
    struct Stuck {
        graph: Graph,
        sink: &'static str,
    }

    impl Patchbay for Stuck {
        fn connect(&mut self, from: &str, to: &str) -> Result<bool, String> {
            self.graph.connect(from, to)
        }

        fn disconnect(&mut self, from: &str, to: &str) -> bool {
            to != self.sink && self.graph.disconnect(from, to)
        }

        fn connected(&self, from: &str, to: &str) -> bool {
            self.graph.connected(from, to)
        }
    }

    /// An output stream on the system ports, to be moved to the two ports of `usb`.
    const ON_SYSTEM: [(&str, &str); 2] = [("me:out_0", "system:playback_1"), ("me:out_1", "system:playback_2")];
    const TO_USB: [(&str, &str); 2] = [("me:out_0", "usb:playback_1"), ("me:out_1", "usb:playback_2")];

    /// Every connection the stream's two ports could be in.
    fn possible() -> Vec<Wire> {
        let sinks = ["system:playback_1", "system:playback_2", "usb:playback_1", "usb:playback_2"];
        ["me:out_0", "me:out_1"].iter().flat_map(|port| sinks.iter().map(move |sink| (port.to_string(), sink.to_string()))).collect()
    }

    #[test]
    fn rewiring_replaces_the_streams_connections_and_leaves_the_others() {
        let other = ("browser:out_0", "system:playback_1");
        let mut graph = Graph::new(&[ON_SYSTEM[0], ON_SYSTEM[1], other], &[]);
        rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap();
        assert_eq!(graph.sorted(), wires(&[other, TO_USB[0], TO_USB[1]]));
        // Already where it should be: nothing changes.
        let mut graph = Graph::new(&TO_USB, &[]);
        rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap();
        assert_eq!(graph.sorted(), wires(&TO_USB));
        // Half there already (one channel was wired by hand).
        let mut graph = Graph::new(&[TO_USB[0], ON_SYSTEM[1]], &[]);
        rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap();
        assert_eq!(graph.sorted(), wires(&TO_USB));
    }

    /// Asking after each refused disconnect took jackd about 8 ms a pair: seconds on a large
    /// interface. A server that does not say what is connected still gets every pair tried, or the
    /// stream would stay on the old interface too.
    #[test]
    fn only_connections_that_are_there_are_taken_down_when_the_server_says_which() {
        let mut graph = Graph::new(&ON_SYSTEM, &[]);
        rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap();
        assert_eq!(graph.wasted, 0);
        assert_eq!(graph.sorted(), wires(&TO_USB));
        let mut graph = Graph { answers: false, ..Graph::new(&ON_SYSTEM, &[]) };
        rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap();
        assert_eq!(graph.sorted(), wires(&TO_USB));
    }

    #[test]
    fn a_failure_on_the_first_channel_keeps_the_old_connections() {
        let mut graph = Graph::new(&ON_SYSTEM, &["usb:playback_1"]);
        let e = rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap_err();
        assert_eq!(e.to_string(), "connecting me:out_0 to usb:playback_1: no such port; its previous connections were put back");
        assert_eq!(graph.sorted(), wires(&ON_SYSTEM));
    }

    #[test]
    fn a_failure_on_a_later_channel_undoes_the_ones_made_and_keeps_the_old_connections() {
        let mut graph = Graph::new(&ON_SYSTEM, &["usb:playback_2"]);
        let e = rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap_err();
        assert_eq!((e.cause.as_str(), e.stuck.len(), e.lost.len()), ("connecting me:out_1 to usb:playback_2: no such port", 0, 0));
        assert_eq!(graph.sorted(), wires(&ON_SYSTEM), "not half on the new interface");
        // A wanted connection that was there before the rewiring stays through the undo.
        let mut graph = Graph::new(&[TO_USB[0], ON_SYSTEM[1]], &["usb:playback_2"]);
        assert!(rewire(&mut graph, &possible(), &wires(&TO_USB)).is_err());
        assert_eq!(graph.sorted(), wires(&[TO_USB[0], ON_SYSTEM[1]]));
    }

    #[test]
    fn an_old_connection_that_cannot_be_put_back_is_named() {
        // Both the new port and one of the old ones went away while rewiring.
        struct Unplugged(Graph);
        impl Patchbay for Unplugged {
            fn connect(&mut self, from: &str, to: &str) -> Result<bool, String> {
                self.0.connect(from, to)
            }
            fn disconnect(&mut self, from: &str, to: &str) -> bool {
                let was = self.0.disconnect(from, to);
                if to == "system:playback_2" {
                    self.0.broken.push("system:playback_2");
                }
                was
            }
            fn connected(&self, from: &str, to: &str) -> bool {
                self.0.connected(from, to)
            }
        }
        let mut graph = Unplugged(Graph::new(&ON_SYSTEM, &["usb:playback_1"]));
        let e = rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap_err();
        assert_eq!(e.lost, wires(&[ON_SYSTEM[1]]));
        assert_eq!(
            e.to_string(),
            "connecting me:out_0 to usb:playback_1: no such port; the stream may be partly wired: could not reconnect system:playback_2 from me:out_1"
        );
        assert_eq!(graph.0.sorted(), wires(&[ON_SYSTEM[0]]));
    }

    #[test]
    fn a_new_connection_that_cannot_be_taken_down_is_named() {
        // The second channel cannot be connected, and the first one, just made, will not come down.
        let mut graph = Stuck { graph: Graph::new(&ON_SYSTEM, &["usb:playback_2"]), sink: "usb:playback_1" };
        let e = rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap_err();
        assert_eq!((e.stuck.as_slice(), e.lost.len()), (&wires(&[TO_USB[0]])[..], 0));
        assert_eq!(
            e.to_string(),
            "connecting me:out_1 to usb:playback_2: no such port; the stream may be partly wired: could not disconnect usb:playback_1 from me:out_0"
        );
        // The old connections are back, next to the one that stayed.
        assert_eq!(graph.graph.sorted(), wires(&[ON_SYSTEM[0], TO_USB[0], ON_SYSTEM[1]]));
    }

    /// An old connection that is there and will not come down left the stream on both interfaces
    /// while the rewiring reported success: a failed disconnect read as "was not connected".
    #[test]
    fn an_old_connection_that_will_not_come_down_fails_the_rewiring_and_keeps_the_old_ones() {
        for sink in ["system:playback_1", "system:playback_2"] {
            let mut graph = Stuck { graph: Graph::new(&ON_SYSTEM, &[]), sink };
            let e = rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap_err();
            assert!(e.cause.contains(sink), "it is named: {e}");
            assert!(e.stuck.is_empty() && e.lost.is_empty(), "the undo was whole: {e}");
            assert_eq!(graph.graph.sorted(), wires(&ON_SYSTEM), "{sink}: on the old interface, as before, and not on the new one");
        }
        // The same sink, not connected to the stream: nothing to take down, nothing wrong.
        let mut graph = Stuck { graph: Graph::new(&[ON_SYSTEM[0]], &[]), sink: "system:playback_2" };
        rewire(&mut graph, &possible(), &wires(&TO_USB)).unwrap();
        assert_eq!(graph.graph.sorted(), wires(&TO_USB));
    }
}
