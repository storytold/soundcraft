//! Playing a surround or height mix on fewer speakers: the fold-down to 7.1, 5.1 or stereo, with the session's trims
//! (Window › Trim and Downmix). The speakers can be listened to that way, and a bounce written.

use crate::pan::{Matrix, apply_matrix};
use crate::{MAX_CHANNELS, main_channels};
use soundcraft_dsp::db_to_gain;
use soundcraft_model::{ChannelFormat, Session, Speaker};
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2};

/// The speakers a mix is folded down to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Downmix {
    Stereo,
    Surround51,
    Surround71,
}

/// The [`EditState`](soundcraft_model::EditState) value with the number of channels the main output is listened to in; 0
/// for the mix as it is.
pub const MONITOR: &str = "downmix.monitor";
/// How the stereo fold-down takes the center and the LFE channel, in dB; the LFE is left out by default.
pub const CENTER: &str = "downmix.center_db";
pub const LFE: &str = "downmix.lfe_db";
pub const CENTER_DB: f64 = -3.0103;
/// An LFE level from here down leaves the channel out.
pub const OFF_DB: f64 = -60.0;
/// The flag for a stereo fold-down that a matrix decoder can take apart again (Lt/Rt).
pub const MATRIX: &str = "downmix.lt_rt";

impl Downmix {
    pub const ALL: [Downmix; 3] = [Downmix::Stereo, Downmix::Surround51, Downmix::Surround71];

    pub fn label(self) -> &'static str {
        match self {
            Downmix::Stereo => "2.0",
            Downmix::Surround51 => "5.1",
            Downmix::Surround71 => "7.1",
        }
    }

    pub fn format(self) -> ChannelFormat {
        match self {
            Downmix::Stereo => ChannelFormat::Stereo,
            Downmix::Surround51 => ChannelFormat::Surround51,
            Downmix::Surround71 => ChannelFormat::Surround71,
        }
    }

    pub fn channels(self) -> usize {
        self.format().channels()
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|d| d.label() == label || (*d == Downmix::Stereo && label.eq_ignore_ascii_case("stereo")))
    }

    /// The session values with its trims: the surrounds, the heights, both in dB, and where the heights go: 0 to the front,
    /// 1 to the surrounds, each to its nearest at 0.5.
    pub fn keys(self) -> [&'static str; 3] {
        match self {
            Downmix::Stereo => ["downmix.20.surround_db", "downmix.20.height_db", "downmix.20.height_place"],
            Downmix::Surround51 => ["downmix.51.surround_db", "downmix.51.height_db", "downmix.51.height_place"],
            Downmix::Surround71 => ["downmix.71.surround_db", "downmix.71.height_db", "downmix.71.height_place"],
        }
    }

    /// Whether a mix in `from` has more channels than these speakers.
    pub fn folds(self, from: ChannelFormat) -> bool {
        from.channels() > self.channels()
    }
}

/// What the main output is listened to in, where the session's mix has more channels than that.
pub fn monitored(s: &Session) -> Option<Downmix> {
    let channels = s.edit.value(MONITOR, 0.0);
    Downmix::ALL.into_iter().find(|d| d.channels() as f64 == channels && d.folds(s.main_format()))
}

/// How a mix is folded down: what each of its channels plays into each channel of `to`.
#[derive(Clone)]
pub struct Fold {
    gains: Matrix,
    channels: usize,
}

impl Fold {
    /// With the trims of `s`.
    pub fn new(s: &Session, from: ChannelFormat, to: Downmix) -> Fold {
        Fold { gains: matrix(s, from, to), channels: to.channels() }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn apply(&self, mix: &[Vec<f32>]) -> Vec<Vec<f32>> {
        let frames = mix.iter().map(Vec::len).max().unwrap_or(0);
        let mut out = vec![vec![0.0; frames]; self.channels];
        apply_matrix(mix, frames, &mut out, &self.gains, 1.0);
        out
    }
}

/// Which side a speaker is on: how much of it goes left and right.
fn sides(sp: Speaker) -> [f32; 2] {
    use Speaker::*;
    match sp {
        L | Ls | Lc | Lss | Lrs | Lw | Ltf | Ltm | Ltr => [1.0, 0.0],
        R | Rs | Rc | Rss | Rrs | Rw | Rtf | Rtm | Rtr => [0.0, 1.0],
        C | Lfe | Cs => [FRAC_1_SQRT_2, FRAC_1_SQRT_2],
    }
}

/// How far back a height speaker is, 0 to 1.
fn depth(sp: Speaker) -> f32 {
    match sp {
        Speaker::Ltf | Speaker::Rtf => 0.0,
        Speaker::Ltr | Speaker::Rtr => 1.0,
        _ => 0.5,
    }
}

/// What `from` plays into the channels of `to`, with the trims of `s`.
pub(crate) fn matrix(s: &Session, from: ChannelFormat, to: Downmix) -> Matrix {
    let mut m = [[0.0f32; MAX_CHANNELS]; MAX_CHANNELS];
    let speakers = from.speakers();
    if speakers.is_empty() {
        // Ambisonics play their W channel.
        if let Some(w) = m.first_mut() {
            [w[0], w[1]] = [FRAC_1_SQRT_2; 2];
        }
        return m;
    }
    let [surround, height, place] = to.keys();
    let db = |key: &str, unset: f64| db_to_gain(s.edit.value(key, unset).clamp(-60.0, 12.0) as f32);
    let trims = Trims {
        surround: db(surround, 0.0),
        height: db(height, 0.0),
        place: s.edit.value(place, 0.5).clamp(0.0, 1.0) as f32,
        center: db(CENTER, CENTER_DB),
        lfe: if s.edit.value(LFE, OFF_DB) <= OFF_DB { 0.0 } else { db(LFE, OFF_DB) },
        lt_rt: s.edit.flag(MATRIX),
    };
    for (row, sp) in m.iter_mut().zip(speakers) {
        match to {
            Downmix::Stereo => [row[0], row[1]] = trims.stereo(*sp),
            Downmix::Surround51 | Downmix::Surround71 => trims.surround(*sp, to, row),
        }
    }
    m
}

struct Trims {
    surround: f32,
    height: f32,
    place: f32,
    center: f32,
    lfe: f32,
    lt_rt: bool,
}

impl Trims {
    /// How much of height speaker `sp` goes to the front and to the surrounds, as loud together as it is alone.
    fn shares(&self, sp: Speaker) -> [f32; 2] {
        let back = (depth(sp) + (self.place - 0.5) * 2.0).clamp(0.0, 1.0) * FRAC_PI_2;
        [back.cos(), back.sin()].map(|share| share * self.height * FRAC_1_SQRT_2)
    }

    /// A surround's place in stereo: ITU-R BS.775 at -3 dB, or out of phase for a matrix decoder.
    fn around(&self, sides: [f32; 2]) -> [f32; 2] {
        let [l, r] = sides;
        if self.lt_rt { [-(0.866 * l + 0.5 * r), 0.5 * l + 0.866 * r] } else { [l * FRAC_1_SQRT_2, r * FRAC_1_SQRT_2] }.map(|g| g * self.surround)
    }

    fn stereo(&self, sp: Speaker) -> [f32; 2] {
        let side = sides(sp);
        match sp {
            Speaker::C => [self.center; 2],
            Speaker::Lfe => [self.lfe; 2],
            _ if sp.is_height() => {
                let [front, back] = self.shares(sp);
                // (the height's -3 dB is in its shares: a surround of its own has it once)
                let around = self.around(side.map(|g| g * back * std::f32::consts::SQRT_2));
                // Without a matrix both go to the same speaker, as loud as one.
                if self.lt_rt {
                    [side[0] * front + around[0], side[1] * front + around[1]]
                } else {
                    let whole = (front * front + (back * self.surround).powi(2)).sqrt();
                    side.map(|g| g * whole)
                }
            }
            Speaker::L | Speaker::R | Speaker::Lc | Speaker::Rc | Speaker::Lw | Speaker::Rw => side,
            _ => self.around(side),
        }
    }

    /// [`Trims::stereo`] for 5.1 (L R C LFE Ls Rs) and 7.1 (L R C LFE Lrs Rrs Lss Rss).
    fn surround(&self, sp: Speaker, to: Downmix, row: &mut [f32; MAX_CHANNELS]) {
        use Speaker::*;
        const H: f32 = FRAC_1_SQRT_2;
        let [l, r] = sides(sp);
        let mut pair = |at: usize, gain: f32| {
            row[at] += l * gain;
            row[at + 1] += r * gain;
        };
        let seven = to == Downmix::Surround71;
        // The surrounds beside the listener.
        let beside = if seven { 6 } else { 4 };
        match sp {
            L | R => pair(0, 1.0),
            Lc | Rc => {
                pair(0, H);
                row[2] += H;
            }
            Lw | Rw => {
                pair(0, H);
                pair(beside, H);
            }
            C => row[2] = 1.0,
            Lfe => row[3] = 1.0,
            Lrs | Rrs | Cs if seven => pair(4, self.surround),
            // The two pairs of 7.1 share one, together as loud as they were.
            Lss | Rss | Lrs | Rrs if !seven => pair(beside, self.surround * H),
            Ls | Rs | Lss | Rss | Lrs | Rrs | Cs => pair(beside, self.surround),
            Ltf | Rtf | Ltm | Rtm | Ltr | Rtr => {
                let [front, back] = self.shares(sp);
                pair(0, front);
                pair(beside, back * self.surround);
            }
        }
    }
}

/// The listening fold-down of the main output, going over from one setting to the next within a block.
pub(crate) struct MonitorFold {
    gains: Matrix,
    plain: bool,
}

impl Default for MonitorFold {
    fn default() -> Self {
        MonitorFold { gains: crate::pan::identity_matrix(MAX_CHANNELS), plain: true }
    }
}

impl MonitorFold {
    /// Folds the first `frames` of `mix` down to `out` when the session says so. False when it is played as it is.
    pub(crate) fn play(&mut self, s: &Session, mix: &[Vec<f32>], frames: usize, out: &mut [Vec<f32>]) -> bool {
        let to = monitored(s);
        if to.is_none() && self.plain {
            return false;
        }
        let want = to.map_or_else(|| crate::pan::identity_matrix(MAX_CHANNELS), |to| matrix(s, s.main_format(), to));
        for (d, o) in out.iter_mut().enumerate() {
            let most = frames.min(o.len());
            let o = o.get_mut(..most).unwrap_or_default();
            o.fill(0.0);
            for (c, src) in mix.iter().take(main_channels(s)).enumerate() {
                let gain = |m: &Matrix| m.get(c).and_then(|row| row.get(d)).copied().unwrap_or(0.0);
                let (from, to) = (gain(&self.gains), gain(&want));
                if from == 0.0 && to == 0.0 {
                    continue;
                }
                let step = (to - from) / frames.max(1) as f32;
                for (i, (o, x)) in o.iter_mut().zip(src).enumerate() {
                    *o += x * (from + step * (i + 1) as f32);
                }
            }
            o.iter_mut().filter(|x| !x.is_finite()).for_each(|x| *x = 0.0);
        }
        (self.gains, self.plain) = (want, to.is_none());
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    /// Untrimmed, stereo is the fold-down bounces always had.
    #[test]
    fn the_untrimmed_stereo_fold_down_is_the_itu_one() {
        let s = Session::default();
        for from in [ChannelFormat::Lcr, ChannelFormat::Surround51, ChannelFormat::Surround61, ChannelFormat::Surround71, ChannelFormat::Atmos916] {
            let m = matrix(&s, from, Downmix::Stereo);
            for (row, sp) in m.iter().zip(from.speakers()) {
                let (l, r) = crate::itu_stereo_fold(*sp);
                assert!(near(row[0], l) && near(row[1], r), "{from:?} {sp:?}: {row:?} for {l}, {r}");
            }
        }
    }

    /// Every speaker is heard at its power or 3 dB under, on its own side, and what a target has itself passes unchanged.
    #[test]
    fn every_channel_lands_on_its_side() {
        let s = Session::default();
        for to in [Downmix::Surround51, Downmix::Surround71] {
            for from in [ChannelFormat::Surround71, ChannelFormat::Atmos714, ChannelFormat::Atmos916] {
                let m = matrix(&s, from, to);
                for (row, sp) in m.iter().zip(from.speakers()) {
                    let power: f32 = row.iter().map(|g| g * g).sum();
                    assert!((0.49..1.01).contains(&power), "{from:?} to {to:?}, {sp:?}: {power}");
                    let [l, r] = sides(*sp);
                    if l == 0.0 || r == 0.0 {
                        let other = if l == 0.0 { [0, 4, 6] } else { [1, 5, 7] };
                        assert!(other.iter().all(|c| row[*c] == 0.0), "{sp:?} stays on its side: {row:?}");
                    }
                }
            }
        }
        let same = matrix(&s, ChannelFormat::Atmos714, Downmix::Surround71);
        for (c, row) in same.iter().take(8).enumerate() {
            assert!(row.iter().enumerate().all(|(d, g)| near(*g, if c == d { 1.0 } else { 0.0 })), "{c}: {row:?}");
        }
    }

    #[test]
    fn the_trims_act_on_their_channels_only() {
        let mut s = Session::default();
        let flat = matrix(&s, ChannelFormat::Atmos714, Downmix::Surround51);
        let [surround, height, place] = Downmix::Surround51.keys();
        s.edit.values.insert(surround.into(), -6.0);
        let low = matrix(&s, ChannelFormat::Atmos714, Downmix::Surround51);
        assert!(near(low[4][4], flat[4][4] * db_to_gain(-6.0)) && low[0] == flat[0] && near(low[8][0], flat[8][0]));
        s.edit.values.remove(surround);
        s.edit.values.insert(height.into(), -12.0);
        s.edit.values.insert(place.into(), 1.0);
        let up = matrix(&s, ChannelFormat::Atmos714, Downmix::Surround51);
        assert!(near(up[8][0], 0.0) && near(up[8][4], FRAC_1_SQRT_2 * db_to_gain(-12.0)), "all to the surrounds: {:?}", up[8]);
        assert_eq!(up[4], flat[4]);
        // Stereo has its own.
        assert_eq!(matrix(&s, ChannelFormat::Atmos714, Downmix::Stereo), matrix(&Session::default(), ChannelFormat::Atmos714, Downmix::Stereo));
        s.edit.set_flag(MATRIX, true);
        let lt_rt = matrix(&s, ChannelFormat::Surround51, Downmix::Stereo);
        assert!(lt_rt[4][0] < 0.0 && lt_rt[4][1] > 0.0 && near(lt_rt[4][0].powi(2) + lt_rt[4][1].powi(2), 1.0));
    }
}
