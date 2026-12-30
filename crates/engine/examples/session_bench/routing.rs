//! A vocal mix with nested buses and parallel returns: what it costs per buffer, and how much of that
//! is one lead and everything it runs through, which has to be done in order within a buffer.

use super::{Options, buffer_length, buffers, play};
use craft_audio::AudioBuffer;
use soundcraft_model::{BusId, ChannelFormat, Clip, Insert, Route, SendSlot, Session, SourceAudio, SourceId, TrackId, TrackKind};
use std::sync::Arc;
use std::time::Duration;

const BUFFERS: [usize; 3] = [32, 128, 256];
/// The plugins of a chain, repeated for a longer one.
const CHAIN: [&str; 5] = ["eq_7band", "compressor", "saturator", "de_esser", "channel_strip"];
const PER_TRACK: usize = 10;
const PER_BUS: usize = 5;
const RATE: usize = 48_000;

pub fn run(o: &Options) -> Result<(), String> {
    let frames = RATE * (o.seconds + 2);
    let (mix, lead) = (vocal_mix(frames, true), vocal_mix(frames, false));
    let tracks = mix.tracks.iter().filter(|t| t.kind != TrackKind::Master).count();
    println!(
        "\nRouting: {tracks} tracks, {PER_TRACK} built-in plugins on each audio track and {PER_BUS} on each bus (one on each return), at 48 kHz."
    );
    println!("Share of a buffer's time on average (in the slowest 1 %), and buffers that took longer than they last:");
    println!("{:>8}  {:>26}  {:>26}  {:>26}", "samples", "one core, as playback", "all cores, as a bounce", "one lead and its buses");
    for buffer in BUFFERS {
        let o = Options { buffer, ..*o };
        let cells = [(&mix, true), (&mix, false), (&lead, true)]
            .map(|(session, live)| play(session, &o, 0, live).map(|t| cell(t, buffer_length(&o), buffers(&o, o.seconds))));
        let [playback, bounce, path] = cells;
        println!("{buffer:>8}  {:>26}  {:>26}  {:>26}", playback?, bounce?, path?);
    }
    Ok(())
}

/// `wanted`: the buffers asked for. A mix far too slow for this computer gives up before that.
fn cell(mut times: Vec<Duration>, length: Duration, wanted: usize) -> String {
    times.sort_unstable();
    let percent = |t: Duration| t.as_secs_f64() / length.as_secs_f64() * 100.0;
    let average = percent(times.iter().sum()) / times.len().max(1) as f64;
    let slow = times.get(times.len() * 99 / 100).copied().map_or(0.0, percent);
    let late = times.iter().filter(|t| **t > length).count();
    if times.len() < wanted {
        return format!("gave up at {average:.0} %, {}/{wanted}", times.len());
    }
    format!("{average:.1} % ({slow:.1} %), {late} late")
}

/// Two leads into a bus, through two more buses to the main mix, with a reverb and a delay fed from
/// the lead bus; backing vocals in a bus of their own, a beat and music. Without `all`: one lead, its
/// buses and the master.
fn vocal_mix(frames: usize, all: bool) -> Session {
    let mut s = Session::default();
    let [leads, vocals, post, backing, verb, delay] =
        ["Leads", "Vocals", "Post", "Backing", "Verb", "Delay"].map(|name| s.add_bus(name, ChannelFormat::Stereo));
    recording(&mut s, frames, ChannelFormat::Mono, Route::Bus(leads));
    if all {
        recording(&mut s, frames, ChannelFormat::Mono, Route::Bus(leads));
        for _ in 0..6 {
            recording(&mut s, frames, ChannelFormat::Mono, Route::Bus(backing));
        }
        for i in 0..12 {
            recording(&mut s, frames, if i % 2 == 0 { ChannelFormat::Stereo } else { ChannelFormat::Mono }, Route::Main);
        }
        bus_track(&mut s, TrackKind::Folder, backing, Route::Main, &chain(PER_BUS));
    }
    let lead_bus = bus_track(&mut s, TrackKind::Folder, leads, Route::Bus(vocals), &chain(PER_BUS));
    bus_track(&mut s, TrackKind::Folder, vocals, Route::Bus(post), &chain(PER_BUS));
    bus_track(&mut s, TrackKind::Aux, post, Route::Main, &chain(PER_BUS));
    if all {
        for (slot, (input, plugin)) in [(verb, "plate_reverb"), (delay, "mod_delay")].into_iter().enumerate() {
            bus_track(&mut s, TrackKind::Aux, input, Route::Main, &[plugin]);
            if let Some(t) = s.track_mut(lead_bus) {
                t.mixer.sends[slot] = Some(SendSlot { level_db: -12.0, ..SendSlot::new(Route::Bus(input)) });
            }
        }
    }
    let master = s.tracks.iter().find(|t| t.kind == TrackKind::Master).map(|t| t.id);
    let master = master.unwrap_or_else(|| s.add_track(TrackKind::Master, ChannelFormat::Stereo, None));
    insert(&mut s, master, &["eq_7band", "maximizer"]);
    s
}

fn chain(plugins: usize) -> Vec<&'static str> {
    CHAIN.into_iter().cycle().take(plugins).collect()
}

fn insert(s: &mut Session, track: TrackId, plugins: &[&str]) {
    if let Some(t) = s.track_mut(track) {
        for (slot, plugin) in t.mixer.inserts.iter_mut().zip(plugins) {
            *slot = Some(Insert::new(*plugin));
        }
    }
}

/// An audio track with noise of its own, so no two tracks share samples in the caches.
fn recording(s: &mut Session, frames: usize, format: ChannelFormat, output: Route) {
    let source = SourceId(1_000_000 + s.tracks.len() as u64);
    let mut x = 0x9E37_79B9 ^ (source.0 as u32).wrapping_mul(2_654_435_761);
    let mut noise = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        (x as f32 / u32::MAX as f32 - 0.5) * 0.1
    };
    let channels = (0..format.channels()).map(|_| (0..frames).map(|_| noise()).collect()).collect();
    s.pool.insert(source, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: RATE as u32, channels })));
    let track = s.add_track(TrackKind::Audio, format, None);
    let clip = Clip::audio(s.new_clip_id(), "noise", source, 0, 0, frames as i64);
    if let Some(t) = s.track_mut(track) {
        t.mixer.output = output;
        if let Some(p) = t.playlist_mut() {
            p.clips.push(clip);
        }
    }
    insert(s, track, &chain(PER_TRACK));
}

fn bus_track(s: &mut Session, kind: TrackKind, input: BusId, output: Route, plugins: &[&str]) -> TrackId {
    let track = s.add_track(kind, ChannelFormat::Stereo, None);
    if let Some(t) = s.track_mut(track) {
        t.mixer.input = Route::Bus(input);
        t.mixer.output = output;
    }
    insert(s, track, plugins);
    track
}
