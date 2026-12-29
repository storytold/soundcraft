//! Listening to the mix in mono, to hear what it loses on one speaker. Bounces and captures of the mix stay as they are.

use crate::downmix::{Downmix, matrix, monitored};
use soundcraft_model::{ChannelFormat, Session};

/// The flag of the session for the main output heard in mono.
pub const MONO_OUTPUT: &str = "options.mono_output";

/// How far the output is on its way to mono: 0 as mixed, 1 mono. It fades, so that the switch doesn't click.
#[derive(Default)]
pub(crate) struct MonoOutput {
    share: f32,
}

impl MonoOutput {
    /// Makes the first `frames` of `out` mono when `on`, on the left and right speakers alike; the others fall silent.
    /// `step` is what the fade does in one sample.
    pub(crate) fn play(&mut self, s: &Session, on: bool, step: f32, frames: usize, out: &mut [Vec<f32>]) {
        let from = self.share;
        let step = if on { step } else { -step };
        self.share = (from + step * frames as f32).clamp(0.0, 1.0);
        if (from == 0.0 && self.share == 0.0) || out.len() < 2 {
            return;
        }
        let format = monitored(s).map_or(s.main_format(), Downmix::format);
        let fold = (format.channels() > 2).then(|| matrix(s, format, Downmix::Stereo));
        let weight = |c: usize| match &fold {
            Some(m) => m.get(c).map_or(0.0, |to| 0.5 * (to[0] + to[1])),
            None => 0.5,
        };
        let channels = if fold.is_some() { format.channels() } else { ChannelFormat::Stereo.channels() }.min(out.len());
        for i in 0..frames {
            let share = (from + step * (i + 1) as f32).clamp(0.0, 1.0);
            let heard: f32 = out.iter().take(channels).enumerate().map(|(c, o)| weight(c) * o.get(i).copied().unwrap_or(0.0)).sum();
            for (c, o) in out.iter_mut().take(channels).enumerate() {
                if let Some(x) = o.get_mut(i) {
                    let mono = if c < 2 { heard } else { 0.0 };
                    *x += (mono - *x) * share;
                }
            }
        }
    }
}
