use craft_audio::AudioBuffer;
use egui::{Color32, Pos2, RawInput, Rect, Shape, vec2};
use serde_json::json;
use soundcraft_model::{ChannelFormat, Clip, ClipId, Session, SourceAudio, SourceId, TrackKind};
use soundcraft_time::SampleRate;
use soundcraft_ui_egui::{Services, SoundApp, waveform};

const WAVE: Color32 = Color32::from_rgb(12, 12, 14);

/// The lines and meshes `f` paints across a 400×100 band on a 2x screen.
fn paint(samples_per_px: f64, f: impl Fn(&egui::Painter, &Session, Rect)) -> Vec<Shape> {
    let mut s = Session::new("t", SampleRate::HZ_48000);
    s.edit.zoom.samples_per_px = samples_per_px;
    let band = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0));
    let ctx = egui::Context::default();
    ctx.set_pixels_per_point(2.0);
    let mut out = ctx.run_ui(RawInput { screen_rect: Some(band), ..Default::default() }, |ui| f(ui.painter(), &s, band));
    out.textures_delta.clear();
    out.shapes.into_iter().map(|c| c.shape).filter(|s| matches!(s, Shape::Path(_) | Shape::Mesh(_))).collect()
}

fn draw(samples: Vec<f32>, samples_per_px: f64) -> Vec<Shape> {
    let clip = Clip::audio(ClipId(1), "c", SourceId(1), 0, 0, samples.len() as i64);
    let audio = SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![samples] });
    paint(samples_per_px, |p, s, band| waveform::draw(waveform::Canvas { painter: p, s, tl: band }, &clip, &audio, 1, band, WAVE))
}

#[test]
fn a_take_draws_its_overview_while_it_records() {
    let blocks = vec![vec![(-0.5, 0.5); 100]];
    let shapes = paint(128.0, |p, s, band| waveform::draw_live(waveform::Canvas { painter: p, s, tl: band }, 1280.0, 128.0, &blocks, band, WAVE));
    let [Shape::Mesh(mesh)] = shapes.as_slice() else { panic!("{shapes:?}") };
    let span = |f: fn(&Pos2) -> f32| mesh.vertices.iter().map(|v| f(&v.pos)).fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v), b.max(v)));
    let ((left, right), (top, bottom)) = (span(|p| p.x), span(|p| p.y));
    assert!((left - 10.0).abs() <= 1.0 && (right - 110.0).abs() <= 1.0, "drawn from {left} to {right}");
    assert!((top - 27.0).abs() <= 1.0 && (bottom - 73.0).abs() <= 1.0, "drawn from {top} to {bottom}");
}

#[test]
fn at_the_sample_level_the_waveform_is_a_line_through_the_samples() {
    let x: Vec<f32> = (0..200).map(|i| (i as f32 * 0.3).sin() * 0.8).collect();
    let shapes = draw(x.clone(), 0.25);
    let [Shape::Path(line)] = shapes.as_slice() else { panic!("{shapes:?}") };
    assert!(line.points.len() > 100);
    for p in &line.points {
        let i = (p.x / 4.0).round() as usize;
        assert!((p.x - i as f32 * 4.0).abs() < 1e-3 && (p.y - (50.0 - x[i] * 46.0)).abs() < 1e-3, "{p:?}");
    }
}

#[test]
fn zoomed_out_a_one_sample_spike_stays_a_point_wide() {
    let mut x = vec![0.0f32; 4800];
    x[1600] = 1.0;
    let shapes = draw(x, 8.0);
    let [Shape::Mesh(mesh)] = shapes.as_slice() else { panic!("{shapes:?}") };
    let tall: Vec<f32> = mesh.vertices.iter().filter(|v| v.pos.y < 40.0).map(|v| v.pos.x).collect();
    let (left, right) = tall.iter().fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
    assert!(right - left <= 1.0 && (199.0..=201.0).contains(&left), "spike drawn from {left} to {right}");
    assert!(mesh.vertices.iter().any(|v| v.pos.y < 5.0 && v.color == WAVE));
}

/// Waveform meshes drawn in a track's row, from `below` its top, once the app has settled.
fn waveforms(ctx: &egui::Context, app: &mut SoundApp, name: &str, below: f32) -> usize {
    let mut shapes = Vec::new();
    for _ in 0..2 {
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), ..Default::default() };
        let mut out = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        shapes = out.shapes;
    }
    let id = app.engine.session().track_by_name(name).unwrap().id.0;
    let row = app.edit_layout.rows.iter().find(|(i, _)| *i == id).unwrap().1;
    let [x0, _, x1, _] = app.edit_layout.timeline;
    let lane = Rect::from_min_max(egui::pos2(x0, row[1] + below), egui::pos2(x1, row[3]));
    shapes.iter().filter(|c| matches!(&c.shape, Shape::Mesh(m) if m.vertices.iter().any(|v| lane.contains(v.pos)))).count()
}

#[test]
fn blocks_hide_waveforms_and_playlist_lanes_show_them() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.engine.execute("track.playlist_duplicate", &json!({"track": "Bass"})).unwrap();
    app.engine.execute("track.view", &json!({"tracks": ["Bass"], "view": "playlists"})).unwrap();
    app.engine.execute("track.view", &json!({"tracks": ["Snare"], "view": "blocks"})).unwrap();
    let main = app.engine.session().track_by_name("Bass").unwrap().height.points();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    assert!(waveforms(&ctx, &mut app, "Kick", 0.0) > 0);
    assert_eq!(waveforms(&ctx, &mut app, "Snare", 0.0), 0);
    assert!(waveforms(&ctx, &mut app, "Bass", main) > 0, "the alternate playlist's lane");
}

#[test]
fn overlapped_crossfades_show_the_outgoing_clip_too() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.engine.execute("edit.fades_create", &json!({"tracks": ["Bass"], "start": {"seconds": 18.2}, "end": {"seconds": 18.7}})).unwrap();
    app.engine.execute("view.zoom_set", &json!({"samples_per_px": 64})).unwrap();
    app.engine.execute("view.scroll", &json!({"to": {"seconds": 18.0}})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    let plain = waveforms(&ctx, &mut app, "Bass", 0.0);
    app.engine.execute("view.waveform_overlapped_crossfades", &json!({"value": true})).unwrap();
    assert_eq!(waveforms(&ctx, &mut app, "Bass", 0.0), plain + 1);
}

/// A 24-bit WAV of `frames` frames, two different channels of swept tones with a few clicks.
fn write_wav(path: &std::path::Path, frames: usize) -> Vec<Vec<f32>> {
    let value = |ch: usize, i: usize| {
        let t = i as f64 / 48_000.0;
        let click = if i % 9973 == ch * 50 { 0.3 } else { 0.0 };
        (t * (700.0 + 90.0 * t) * (ch + 1) as f64).sin() * 0.6 * (0.3 + 0.7 * (t * 3.0).sin().abs()) + click
    };
    let raw = |ch, i| (value(ch, i) * 8_388_607.0) as i32;
    let size = (frames * 6) as u32;
    let mut out = Vec::with_capacity(44 + frames * 6);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    for v in [1u16, 2] {
        out.extend(v.to_le_bytes());
    }
    out.extend(48_000u32.to_le_bytes());
    out.extend((48_000u32 * 6).to_le_bytes());
    for v in [6u16, 24] {
        out.extend(v.to_le_bytes());
    }
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    for i in 0..frames {
        for ch in 0..2 {
            out.extend(raw(ch, i).to_le_bytes().iter().take(3));
        }
    }
    std::fs::write(path, out).unwrap();
    (0..2).map(|ch| (0..frames).map(|i| raw(ch, i) as f32 / 8_388_608.0).collect()).collect()
}

/// What one pass draws of `clip`, which plays `audio`, over a 400×100 band scrolled to `scroll`.
fn frame(ctx: &egui::Context, audio: &SourceAudio, clip: &Clip, (zoom, scroll, flag): (f64, i64, Option<&str>)) -> Vec<Shape> {
    let mut s = Session::new("t", SampleRate::HZ_48000);
    s.edit.zoom.samples_per_px = zoom;
    s.edit.zoom.scroll = scroll;
    if let Some(flag) = flag {
        s.edit.set_flag(flag, true);
    }
    let band = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0));
    ctx.set_pixels_per_point(2.0);
    let mut out = ctx.run_ui(RawInput { screen_rect: Some(band), ..Default::default() }, |ui| {
        waveform::draw(waveform::Canvas { painter: ui.painter(), s: &s, tl: band }, clip, audio, 2, band, WAVE);
    });
    out.textures_delta.clear();
    out.shapes.into_iter().map(|c| c.shape).filter(|s| matches!(s, Shape::Path(_) | Shape::Mesh(_))).collect()
}

/// [`frame`] at first, and as soon as it is `done`. The detail is read on another thread, after any audio other
/// tests play, so nobody can say how long that takes: what is drawn after half a minute is returned as it is, for
/// the caller to find wrong.
fn drawn_until(
    ctx: &egui::Context,
    audio: &SourceAudio,
    clip: &Clip,
    view: (f64, i64, Option<&str>),
    done: impl Fn(&[Shape]) -> bool,
) -> [Vec<Shape>; 2] {
    let first = frame(ctx, audio, clip, view);
    let mut last = first.clone();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !done(&last) && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(10));
        last = frame(ctx, audio, clip, view);
    }
    [first, last]
}

/// The top and bottom of what `shapes` draw in each half point across, for each channel's band.
fn silhouette(shapes: &[Shape]) -> Vec<(f32, f32)> {
    let mut out = vec![(f32::MAX, f32::MIN); 1602];
    let mut add = |p: Pos2| {
        let at = (p.x * 2.0).round().clamp(0.0, 800.0) as usize + if p.y < 50.0 { 0 } else { 801 };
        out[at] = (out[at].0.min(p.y), out[at].1.max(p.y));
    };
    for shape in shapes {
        match shape {
            Shape::Mesh(m) => m.vertices.iter().for_each(|v| add(v.pos)),
            Shape::Path(p) => p.points.iter().for_each(|&p| add(p)),
            _ => {}
        }
    }
    out
}

/// How far apart two drawings are, in points: the average over the half points both draw in.
fn apart(a: &[Shape], b: &[Shape]) -> f32 {
    let pairs = silhouette(a).into_iter().zip(silhouette(b)).filter(|(a, b)| a.0 <= a.1 && b.0 <= b.1);
    let (sum, n) = pairs.fold((0.0, 0), |(sum, n), (a, b)| (sum + (a.0 - b.0).abs() + (a.1 - b.1).abs(), n + 2));
    sum / n as f32
}

/// The first and last half point each channel's band is drawn in, or `None` for a band with nothing in it.
fn extent(shapes: &[Shape]) -> [Option<(usize, usize)>; 2] {
    let bins = silhouette(shapes);
    [&bins[..801], &bins[801..]].map(|band| {
        let mut drawn = band.iter().enumerate().filter(|(_, b)| b.0 <= b.1).map(|(at, _)| at);
        let first = drawn.next()?;
        Some((first, drawn.next_back().unwrap_or(first)))
    })
}

/// Zoomed in, a take played from disk (as every long take is once its session is opened again)
/// looks as it did when it was imported and still in memory, across the parts it is read in.
#[test]
fn a_take_played_from_disk_draws_like_one_in_memory_when_zoomed_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("take.wav");
    let frames = 400_000;
    let memory = SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: write_wav(&path, frames) });
    let disk = soundcraft_mix::open_streamed(&path, 48_000, 0).unwrap().expect("a WAV plays from disk");
    let clip = Clip::audio(ClipId(1), "c", SourceId(1), 0, 0, frames as i64);
    let ctx = egui::Context::default();
    // Around the ends of the parts at frames 32768 and 131072, and the end of the file.
    for scroll in [0, 32_700, 131_000, 399_000] {
        for (zoom, flag) in [(0.25, None), (1.5, None), (8.0, None), (8.0, Some("waveform.power")), (40.0, Some("waveform.rectified")), (63.0, None)]
        {
            let view = (zoom, scroll, flag);
            let b = frame(&ctx, &memory, &clip, view);
            assert!(!b.is_empty());
            let b = silhouette(&b);
            let close = |(a, b): (&(f32, f32), &(f32, f32))| (a.0 - b.0).abs() < 0.02 && (a.1 - b.1).abs() < 0.02;
            let [_, a] = drawn_until(&ctx, &disk, &clip, view, |a| silhouette(a).iter().zip(&b).all(close));
            for (x, (a, b)) in silhouette(&a).iter().zip(&b).enumerate() {
                assert!(close((a, b)), "zoom {zoom} at {scroll}, {flag:?}: {a:?} not {b:?} at {x}");
            }
        }
    }
}

/// Between the overview and the samples, runs shorter than the overview's follow the audio closely.
#[test]
fn a_take_played_from_disk_keeps_its_shape_at_middle_zooms() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("take.wav");
    let frames = 400_000;
    let memory = SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: write_wav(&path, frames) });
    let disk = soundcraft_mix::open_streamed(&path, 48_000, 0).unwrap().expect("a WAV plays from disk");
    let clip = Clip::audio(ClipId(1), "c", SourceId(1), 0, 0, frames as i64);
    let ctx = egui::Context::default();
    let view = (100.0, 120_000, None);
    let exact = frame(&ctx, &memory, &clip, view);
    let off = |shapes: &[Shape]| apart(shapes, &exact);
    // The overview is drawn at once, before the detail has been read.
    let first = std::cell::Cell::new(None);
    let [overview, detail] = drawn_until(&ctx, &disk, &clip, view, |now| {
        let overview = first.get().unwrap_or_else(|| off(now));
        first.set(Some(overview));
        off(now) * 1.5 < overview
    });
    assert!(
        !overview.is_empty() && off(&detail) * 1.5 < off(&overview),
        "off by {} points on average, the overview by {}",
        off(&detail),
        off(&overview)
    );
}

/// A stretched clip is drawn as it plays, slower or faster and from the middle of its file: like a
/// render of it, at any zoom, from memory and from disk.
#[test]
fn a_stretched_clip_draws_what_it_plays() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("take.wav");
    let audio = AudioBuffer { sample_rate: 48_000, channels: write_wav(&path, 400_000) };
    let disk = soundcraft_mix::open_streamed(&path, 48_000, 0).unwrap().expect("a WAV plays from disk");
    let ctx = egui::Context::default();
    let (start, length) = (7_000, 180_000);
    for stretch in [0.6, 4.0 / 3.0, 3.0] {
        let mut s = Session::new("t", SampleRate::HZ_48000);
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("A"));
        let source = soundcraft_engine::io::add_source(&mut s, "take", audio.clone(), None, soundcraft_model::FileFormat::Wav);
        let clip = Clip { stretch, ..Clip::audio(ClipId(90), "c", source, 41_000, start, length) };
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip.clone());
        let heard = SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: soundcraft_mix::render_clips(&s, track, clip.range()) });
        let played = Clip::audio(ClipId(91), "c", source, 0, start, length);
        for (zoom, flag) in [(0.25, None), (1.5, None), (8.0, None), (8.0, Some("waveform.power")), (40.0, Some("waveform.rectified"))] {
            for scroll in [start, 90_000, 170_000] {
                let view = (zoom, scroll, flag);
                let want = frame(&ctx, &heard, &played, view);
                // Each channel is drawn over the same stretch of the view, within a column.
                let near = |a: usize, b: usize| a.abs_diff(b) <= 2;
                let same = |g: Option<(usize, usize)>, w: Option<(usize, usize)>| {
                    matches!((g, w), (None, None)) || matches!((g, w), (Some(g), Some(w)) if near(g.0, w.0) && near(g.1, w.1))
                };
                let alike = |got: &[Shape]| extent(got).into_iter().zip(extent(&want)).all(|(g, w)| same(g, w)) && apart(got, &want) < 1.0;
                let [_, disk] = drawn_until(&ctx, &disk, &clip, view, alike);
                for (from, got) in [("memory", frame(&ctx, s.pool.get(source).unwrap(), &clip, view)), ("disk", disk)] {
                    let (ends_got, ends_want) = (extent(&got), extent(&want));
                    for (band, (g, w)) in ends_got.into_iter().zip(ends_want).enumerate() {
                        assert!(
                            same(g, w),
                            "stretch {stretch}, zoom {zoom} at {scroll}, {flag:?}, from {from}: channel {band} is drawn over {g:?} half points, not {w:?}"
                        );
                    }
                    let off = apart(&got, &want);
                    assert!(off < 1.0, "stretch {stretch}, zoom {zoom} at {scroll}, {flag:?}, from {from}: {off} points off on average");
                }
            }
        }
    }
}
