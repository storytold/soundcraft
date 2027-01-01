//! Matched send-lane validation benchmark. No devices/plugins outside the built-in mixer.
//! cargo run --release -p soundcraft-mix --example send_validation_bench -- 64 10 10000 128
use craft_audio::AudioBuffer;
use soundcraft_mix::{MixEngine, PreparedSendSession};
use soundcraft_model::{
    AutoParam, AutomationLane, AutomationPoint, ChannelFormat, Clip, Insert, Route, SendSlot, Session, SourceAudio, SourceId, TrackKind,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn fixture(tracks: usize, frames: usize, points: usize, mute: bool) -> Session {
    let mut s = Session::default();
    s.pool.insert(
        SourceId(1_000_000),
        Arc::new(SourceAudio::new(AudioBuffer {
            sample_rate: 48_000,
            channels: vec![(0..frames).map(|i| (i as f32 * 0.01).sin() * 0.001).collect()],
        })),
    );
    let bus = s.add_bus("Send", ChannelFormat::Stereo);
    for _ in 0..tracks {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let tr = s.track_mut(t).expect("track");
        tr.playlist_mut().expect("playlist").clips.push(Clip::audio(id, "synthetic", SourceId(1_000_000), 0, 0, frames as i64));
        tr.mixer.output = Route::None;
        tr.mixer.inserts[0] = Some(Insert::new("eq_7band"));
        tr.mixer.inserts[1] = Some(Insert::new("compressor"));
        let mut send = SendSlot::new(Route::Bus(bus));
        send.level_db = 0.0;
        tr.mixer.sends[0] = Some(send);
        let mut lane = AutomationLane::new(if mute { AutoParam::SendMute(0) } else { AutoParam::SendPan(0) });
        lane.points = (0..points)
            .map(|k| AutomationPoint {
                at: ((k as u128 * frames as u128) / (points.max(2) - 1) as u128) as i64,
                value: if mute { (k % 2) as f32 } else { (k % 9) as f32 / 4.0 - 1.0 },
            })
            .collect();
        tr.automation.push(lane);
    }
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).expect("aux").mixer.input = Route::Bus(bus);
    s
}

fn render(s: &Session, prepared: Option<&PreparedSendSession>, frames: usize, block: usize) -> (Duration, Vec<Vec<f32>>) {
    let mut eng = MixEngine::new(48_000.0, block);
    eng.set_offline(true);
    let mut output: Vec<Vec<f32>> = (0..2).map(|_| Vec::with_capacity(frames)).collect();
    let mut buf = vec![vec![0.0; block]; 2];
    let start = Instant::now();
    for at in (0..frames).step_by(block) {
        let n = (frames - at).min(block);
        match prepared {
            Some(p) => eng.render_prepared(p, at as i64, n, &mut buf),
            None => eng.render(s, at as i64, n, &mut buf),
        }
        for (src, dst) in buf.iter().zip(&mut output) {
            dst.extend_from_slice(&src[..n]);
        }
    }
    (start.elapsed(), output)
}

fn main() {
    soundcraft_mix::mark_audio_thread(); // Keep both offline renders on this thread.
    let args: Vec<usize> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let tracks = args.first().copied().unwrap_or(64);
    let frames = args.get(1).copied().unwrap_or(10) * 48_000;
    let points = args.get(2).copied().unwrap_or(10_000);
    let block = args.get(3).copied().unwrap_or(128).clamp(16, 16_384);
    for mute in [false, true] {
        let s = Arc::new(fixture(tracks, frames, points, mute));
        let mut samples = [Duration::ZERO; 31];
        for sample in &mut samples {
            let start = Instant::now();
            let index = std::hint::black_box(PreparedSendSession::owned(Arc::clone(&s)));
            *sample = start.elapsed();
            drop(index);
        }
        samples.sort_unstable();
        let prepared = PreparedSendSession::owned(Arc::clone(&s));
        let prep = samples[15];
        assert!(prepared.is_prepared());
        let mut ordinary = Vec::new();
        let mut optimized = Vec::new();
        for trial in 0..5 {
            let (o, p) = if trial % 2 == 0 {
                let o = render(&s, None, frames, block);
                (o, render(&s, Some(&prepared), frames, block))
            } else {
                let p = render(&s, Some(&prepared), frames, block);
                (render(&s, None, frames, block), p)
            };
            assert_eq!(o.1.len(), p.1.len());
            assert!(o.1.iter().zip(&p.1).all(|(a, b)| a.len() == b.len() && a.len() == frames));
            assert!(o.1.iter().flatten().any(|x| x.abs() > 0.0));
            assert!(o.1.iter().flatten().zip(p.1.iter().flatten()).all(|(a, b)| a.to_bits() == b.to_bits()), "PCM mismatch");
            ordinary.push(o.0.as_secs_f64());
            optimized.push(p.0.as_secs_f64());
        }
        ordinary.sort_by(f64::total_cmp);
        optimized.sort_by(f64::total_cmp);
        println!(
            "{} tracks={tracks} points={points} block={block} prepare_ms={:.3} ordinary_s={:.4} prepared_s={:.4} bit_equal=true",
            if mute { "mute" } else { "pan" },
            prep.as_secs_f64() * 1000.0,
            ordinary[2],
            optimized[2]
        );
    }
}
