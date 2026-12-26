//! With the real models, in the folder `SOUNDCRAFT_UNMIX_MODELS` names; without it there is nothing to test.
use soundcraft_unmix::{Model, Part, Progress, separate};

#[test]
fn the_parts_are_the_mix_again_and_hold_their_instrument() {
    let Some(dir) = std::env::var_os("SOUNDCRAFT_UNMIX_MODELS").map(std::path::PathBuf::from) else { return };
    let rate = 48_000u32;
    let t = |i: usize| i as f32 / rate as f32;
    let bass = |i: usize| (t(i) * 55.0 * std::f32::consts::TAU).sin().signum() * 0.2 * (-(t(i) * 2.0).fract() * 1.5).exp();
    let hit = |i: usize| {
        let at = (t(i) * 2.0).fract() / 2.0;
        (std::f32::consts::TAU * (50.0 * at + 6.0 * (1.0 - (-at * 60.0).exp()))).sin() * (-at * 25.0).exp() * 0.5
    };
    let mix: Vec<Vec<f32>> = [0.9, 1.0].iter().map(|g| (0..rate as usize * 10).map(|i| (bass(i) + hit(i)) * g).collect()).collect();
    for (model, mono) in [(Model::Four, false), (Model::Six, true)] {
        let mix = if mono { mix[..1].to_vec() } else { mix.clone() };
        let p = Progress::default();
        let parts = separate(&dir.join(model.file()), model, &mix, rate, &p).expect("it runs");
        assert_eq!(p.done.load(std::sync::atomic::Ordering::Relaxed), 2);
        for (c, channel) in mix.iter().enumerate() {
            for (i, x) in channel.iter().enumerate() {
                let sum: f32 = parts.iter().map(|(_, s)| s[c][i]).sum();
                assert!((sum - x).abs() < 1e-5, "{model:?} channel {c} frame {i}: {sum}, not {x}");
            }
        }
        // How much of a part is the sound that belongs there.
        let like = |part: Part, of: &dyn Fn(usize) -> f32| {
            let Some((_, s)) = parts.iter().find(|(p, _)| *p == part) else { return 0.0 };
            let (mut xy, mut xx, mut yy) = (0.0f64, 0.0f64, 0.0f64);
            for (i, x) in s[0].iter().enumerate() {
                let y = f64::from(of(i));
                (xy, xx, yy) = (xy + f64::from(*x) * y, xx + f64::from(*x).powi(2), yy + y * y);
            }
            xy / (xx * yy).sqrt().max(1e-12)
        };
        let (b, d) = (like(Part::Bass, &bass), like(Part::Drums, &hit));
        assert!(b > 0.9 && d > 0.8, "{model:?}: bass {b:.3}, drums {d:.3}");
    }
}
