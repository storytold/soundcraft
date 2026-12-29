//! A plugin that rests on silence has to sound as if it never did.

use crate::Plugin;

const BLOCK: usize = 256;
/// 360 dB below full scale: what a filter that rests leaves out is smaller still.
const INAUDIBLE: f32 = 1.0e-18;

/// Plays bursts of sound with long silences between them to two copies of a plugin, one of them always
/// rendering in full, and expects the same sound and gain reduction from both. Every setting is moved
/// away from its default, some during a silence.
pub(super) fn rests_like_the_full_render<P: Plugin>(new: fn() -> P, render: Render<P>, at_rest: fn(&P) -> bool) {
    compare(new, render, at_rest, &[], INAUDIBLE);
}

/// The same for a plugin with a tail, which is left out once it is 180 dB down. `set` holds in place of the settings above.
pub(super) fn rests_once_the_tail_has_ended<P: Plugin>(new: fn() -> P, render: Render<P>, at_rest: fn(&P) -> bool, set: &[(&str, f32)]) {
    compare(new, render, at_rest, set, 1.0e-8);
}

type Render<P> = fn(&mut P, &mut [Vec<f32>], usize);

fn compare<P: Plugin>(new: fn() -> P, render: Render<P>, at_rest: fn(&P) -> bool, set: &[(&str, f32)], inaudible: f32) {
    for lean in [0.0f32, 0.15, 0.35, 0.6] {
        let (mut rests, mut full) = (new(), new());
        let params = rests.info().params;
        for p in [&mut rests, &mut full] {
            p.prepare(48_000.0, BLOCK, 2);
            for i in params {
                p.set_param(i.id, i.default + (i.max - i.default) * lean);
            }
            for (id, v) in set {
                p.set_param(id, *v);
            }
        }
        let mut rested = 0;
        for block in 0..4000usize {
            // A second or so of sound in every ten.
            let loud = block % 2000 < 200;
            if block == 1500 {
                for (i, p) in params.iter().enumerate().filter(|(i, _)| i % 3 == 0) {
                    let to = p.min + (p.max - p.min) * (0.2 + 0.02 * i as f32);
                    rests.set_param(p.id, to);
                    full.set_param(p.id, to);
                }
            }
            let sample = |c: usize, n: usize| if loud { ((block * BLOCK + n) as f32 * (0.031 + 0.2 * c as f32)).sin() * 0.8 } else { 0.0 };
            let mut a: Vec<Vec<f32>> = (0..2).map(|c| (0..BLOCK).map(|n| sample(c, n)).collect()).collect();
            let mut b = a.clone();
            // Calls that play nothing, as a sound ends: no time passes for what still rings.
            if block % 2000 == 200 {
                for _ in 0..400 {
                    rests.process(&mut [], BLOCK);
                    render(&mut full, &mut [], BLOCK);
                    rests.process(&mut a.clone(), 0);
                    render(&mut full, &mut b.clone(), 0);
                }
            }
            rested += usize::from(!loud && at_rest(&rests));
            rests.process(&mut a, BLOCK);
            render(&mut full, &mut b, BLOCK);
            assert!(a.iter().chain(&b).flatten().all(|x| x.is_finite()), "lean {lean}, block {block}: a sample that is no number");
            let apart = a.iter().flatten().zip(b.iter().flatten()).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max);
            assert!(apart <= inaudible, "lean {lean}, block {block}: {apart:e} apart");
            assert_eq!(rests.gain_reduction_db(), full.gain_reduction_db(), "lean {lean}, block {block}");
        }
        assert!(rested > 100, "lean {lean}: it never rested, so this compared nothing");
    }
}
