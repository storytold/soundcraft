//! The typical test project of #2880, built from engine commands. The checks in `typical_project.rs` run on it
//! in CI, and `examples/phase1-runner.rs` plays it in the desktop app.

use std::path::Path;

use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_engine::Engine;

pub const RATE: u32 = 48_000;
pub const SECONDS: u32 = 120;

#[derive(Clone, Copy)]
enum Wave {
    Tone,
    Noise,
    Clicks,
}

/// The generated sources, used in turn by the audio tracks: 4 mono, 2 stereo, two of them at 44.1 kHz
/// so that import resamples.
const SOURCES: [(Wave, u32, u16); 6] = [
    (Wave::Tone, 48_000, 1),
    (Wave::Noise, 48_000, 1),
    (Wave::Clicks, 44_100, 1),
    (Wave::Tone, 44_100, 1),
    (Wave::Noise, 48_000, 2),
    (Wave::Tone, 48_000, 2),
];

/// A deterministic noise sample in [-1, 1), so every machine builds the same audio.
fn noise(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*seed >> 8) as f32 / 8_388_608.0 - 1.0
}

fn make_audio(wave: Wave, rate: u32, channels: u16) -> AudioBuffer {
    let mut buf = AudioBuffer::new(rate, channels, (rate * SECONDS) as usize);
    let mut seed = 1;
    for (c, channel) in buf.channels.iter_mut().enumerate() {
        let hz = 220.0 * (c + 1) as f64;
        for (i, x) in channel.iter_mut().enumerate() {
            *x = match wave {
                Wave::Tone => 0.2 * (std::f64::consts::TAU * hz * i as f64 / f64::from(rate)).sin() as f32,
                Wave::Noise => 0.2 * noise(&mut seed),
                // A short decaying burst every half second.
                Wave::Clicks => match i % (rate as usize / 2) {
                    k @ 0..64 => 0.5 * (1.0 - k as f32 / 64.0),
                    _ => 0.0,
                },
            };
        }
    }
    buf
}

/// Runs one engine command; the project is built from commands only.
pub fn run(e: &mut Engine, id: &str, params: Value) -> Value {
    e.execute(id, &params).unwrap_or_else(|err| panic!("{id} {params}: {err}"))
}

pub fn id_at(v: &Value, pointer: &str) -> u64 {
    v.pointer(pointer).and_then(Value::as_u64).unwrap_or_else(|| panic!("no id at {pointer} in {v}"))
}

pub fn seconds(s: u32) -> Value {
    json!({"seconds": s})
}

/// Slow on purpose (a few seconds in a debug build): the project is the 2-minute, 10-track one of #2880.
///
/// Builds the typical project in `dir` (which also receives the generated source files): one audio
/// track per entry of `audio_tracks` (at least 2; 6 gives the 10-track project of #2880), two MIDI
/// tracks, an aux with a plate reverb, and a folder holding the last two audio tracks.
pub fn build(dir: &Path, audio_tracks: usize) -> Engine {
    let mut e = Engine::default();
    run(&mut e, "session.new", json!({"name": "Typical", "sample_rate": RATE}));
    let mut audio = Vec::new();
    for i in 0..audio_tracks {
        let k = i % SOURCES.len();
        let (wave, rate, channels) = SOURCES[k];
        let path = dir.join(format!("source-{k}.wav"));
        if !path.exists() {
            let opts = EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
            std::fs::write(&path, craft_audio::encode(&make_audio(wave, rate, channels), &opts).unwrap()).unwrap();
        }
        let r = run(&mut e, "file.import_audio", json!({"path": path}));
        let (track, clip) = (id_at(&r, "/imported/0/track"), id_at(&r, "/imported/0/clip"));
        run(&mut e, "mix.volume", json!({"tracks": [track], "db": -9}));
        audio.push((track, clip));
    }
    let (first, second) = (audio[0], audio[1]);
    run(&mut e, "mix.insert", json!({"track": first.0, "slot": 0, "plugin": "cleanq"}));
    run(&mut e, "mix.insert", json!({"track": second.0, "slot": 0, "plugin": "compressor"}));
    run(&mut e, "clip.gain", json!({"clip": first.1, "db": -3}));
    run(&mut e, "edit.fades_create", json!({"clip": first.1, "side": "in", "length": RATE}));
    for (at, db) in [(0, -20), (30, -9), (90, -9), (120, -20)] {
        run(&mut e, "automation.set_point", json!({"track": second.0, "param": "volume", "at": seconds(at), "value": db}));
    }

    // (name, instrument, first pitches, ticks between notes, notes): a note every two quarters for the
    // synth and every quarter for the drums, over 100 s.
    for (name, plugin, pitches, step, notes) in
        [("Synth", "subtractive_synth", &[48, 52, 55, 60][..], 1920, 100), ("Drums", "drum_synth", &[36, 42, 38, 42][..], 960, 200)]
    {
        let track = id_at(&run(&mut e, "track.new", json!({"kind": "instrument", "name": name})), "/tracks/0");
        run(&mut e, "mix.instrument", json!({"track": track, "plugin": plugin}));
        run(&mut e, "mix.volume", json!({"tracks": [track], "db": -12}));
        let clip = id_at(&run(&mut e, "midi.new_clip", json!({"track": track, "start": 0, "end": seconds(SECONDS)})), "/clip");
        for n in 0..notes {
            run(&mut e, "midi.note_add", json!({"clip": clip, "pitch": pitches[n % pitches.len()], "start_ticks": n * step, "length_ticks": 240}));
        }
    }

    let aux = id_at(&run(&mut e, "track.new", json!({"kind": "aux", "name": "Plate"})), "/tracks/0");
    run(&mut e, "track.input", json!({"tracks": [aux], "input": "Plate", "create_bus": true}));
    run(&mut e, "mix.insert", json!({"track": aux, "slot": 0, "plugin": "plate_reverb"}));
    for (track, _) in [first, second] {
        run(&mut e, "mix.send", json!({"track": track, "bus": "Plate", "level_db": -12}));
    }

    let last_two: Vec<u64> = audio[audio.len() - 2..].iter().map(|(t, _)| *t).collect();
    run(&mut e, "track.move_to_new_folder", json!({"tracks": last_two, "name": "Folder"}));
    for (name, at) in [("Verse", 30), ("Chorus", 60), ("Outro", 90)] {
        run(&mut e, "markers.add", json!({"name": name, "at": seconds(at)}));
    }
    e
}
