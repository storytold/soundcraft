//! Exact quarter-note fractions until each event boundary is placed on the native MIDI grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rat(i64, i64);

impl Rat {
    pub const ZERO: Self = Self(0, 1);
    pub const ONE: Self = Self(1, 1);
    pub fn int(n: i64) -> Self {
        Self(n, 1)
    }
    pub fn new(n: i128, d: i128) -> Result<Self, String> {
        if d <= 0 {
            return Err("expected a positive denominator".into());
        }
        let (mut a, mut b) = (n.unsigned_abs(), d as u128);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let g = a as i128;
        let small = |v| i64::try_from(v).map_err(|_| "number exceeds the score's exact range".to_string());
        Ok(Self(small(n / g)?, small(d / g)?))
    }
    pub fn parse(s: &str) -> Result<Self, String> {
        let err = || format!("invalid numeric literal {s}");
        if let Some((a, b)) = s.split_once('/') {
            return Self::new(a.parse::<i64>().map_err(|_| err())?.into(), b.parse::<i64>().map_err(|_| err())?.into());
        }
        let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
        if frac.len() > 15 {
            return Err(err());
        }
        let digits: i128 = format!("{whole}{frac}").parse().map_err(|_| err())?;
        Self::new(digits, 10_i128.pow(frac.len() as u32))
    }
    pub fn add(self, v: Self) -> Result<Self, String> {
        let n = (i128::from(self.0) * i128::from(v.1)).checked_add(i128::from(v.0) * i128::from(self.1)).ok_or("score time overflow")?;
        Self::new(n, i128::from(self.1) * i128::from(v.1))
    }
    pub fn neg(self) -> Result<Self, String> {
        Self::new(-i128::from(self.0), self.1.into())
    }
    pub fn sub(self, v: Self) -> Result<Self, String> {
        let n = i128::from(self.0) * i128::from(v.1) - i128::from(v.0) * i128::from(self.1);
        Self::new(n, i128::from(self.1) * i128::from(v.1))
    }
    pub fn mul(self, v: Self) -> Result<Self, String> {
        Self::new(i128::from(self.0) * i128::from(v.0), i128::from(self.1) * i128::from(v.1))
    }
    pub fn div(self, v: Self) -> Result<Self, String> {
        if v.0 == 0 {
            return Err("division by zero".into());
        }
        Self::new(i128::from(self.0) * i128::from(v.1) * i128::from(v.0.signum()), i128::from(self.1) * i128::from(v.0).abs())
    }
    pub fn lt(self, v: Self) -> bool {
        i128::from(self.0) * i128::from(v.1) < i128::from(v.0) * i128::from(self.1)
    }
    pub fn as_int(self) -> Result<i64, String> {
        (self.1 == 1).then_some(self.0).ok_or_else(|| "expected a whole number".into())
    }
    pub fn value(self) -> f64 {
        self.0 as f64 / self.1 as f64
    }
    pub fn ticks(self) -> Result<i64, String> {
        if self.0 < 0 || Self::int(1_000_000).lt(self) {
            return Err("position outside 0–1,000,000 beats".into());
        }
        Ok(((i128::from(self.0) * 960 + i128::from(self.1) / 2) / i128::from(self.1)) as i64)
    }
}
