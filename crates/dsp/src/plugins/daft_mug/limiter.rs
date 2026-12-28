//! The limiter at the output: it looks 1.5 ms ahead, so the gain is down when the peak comes. The
//! delay is there with the limiter off too, so the latency never changes.

const LOOKAHEAD_SECS: f64 = 0.0015;

pub(super) struct Limiter {
    n: usize,
    l: Vec<f32>,
    r: Vec<f32>,
    need: Vec<f32>,
    lowest: Vec<f32>,
    w: usize,
    m: usize,
    sum: f64,
    state: f32,
    release: f32,
}

impl Limiter {
    pub(super) fn new() -> Self {
        let mut s =
            Self { n: 2, l: Vec::new(), r: Vec::new(), need: Vec::new(), lowest: Vec::new(), w: 0, m: 0, sum: 2.0, state: 1.0, release: 0.001 };
        s.prepare(48_000.0);
        s
    }

    pub(super) fn prepare(&mut self, sr: f64) {
        self.n = ((LOOKAHEAD_SECS * sr).round() as usize).max(2);
        self.l = vec![0.0; self.n + 1];
        self.r = vec![0.0; self.n + 1];
        self.need = vec![1.0; self.n + 1];
        self.lowest = vec![1.0; self.n];
        self.release = 1.0 - (-1.0 / (0.08 * sr) as f32).exp();
        self.reset();
    }

    pub(super) fn reset(&mut self) {
        self.l.fill(0.0);
        self.r.fill(0.0);
        self.need.fill(1.0);
        self.lowest.fill(1.0);
        self.w = 0;
        self.m = 0;
        self.sum = self.n as f64;
        self.state = 1.0;
    }

    pub(super) fn latency(&self) -> usize {
        self.n
    }

    /// Keeps the sound under `ceiling` (a factor), or only delays it with none. Returns the lowest gain it took.
    pub(super) fn process(&mut self, l: &mut [f32], r: &mut [f32], ceiling: Option<f32>) -> f32 {
        let len = self.l.len();
        let mut least = 1f32;
        for (x, y) in l.iter_mut().zip(r) {
            let (a, b) = (finite(*x), finite(*y));
            let peak = a.abs().max(b.abs());
            let need = ceiling.map_or(1.0, |c| if peak > c { c / peak } else { 1.0 });
            self.need[self.w] = need;
            let low = self.need.iter().fold(need, |m, g| m.min(*g));
            self.sum += f64::from(low) - f64::from(self.lowest[self.m]);
            self.lowest[self.m] = low;
            self.m = (self.m + 1) % self.n;
            let mean = (self.sum / self.n as f64) as f32;
            self.state = if mean < self.state { mean } else { self.state + (mean - self.state) * self.release };
            let g = self.state;
            let read = (self.w + 1) % len;
            let (out_l, out_r) = (self.l[read] * g, self.r[read] * g);
            self.l[self.w] = a;
            self.r[self.w] = b;
            self.w = read;
            (*x, *y) = match ceiling {
                // Rounding alone can still be over.
                Some(c) => (out_l.clamp(-c, c), out_r.clamp(-c, c)),
                None => (out_l, out_r),
            };
            least = least.min(g);
        }
        least
    }
}

fn finite(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}
