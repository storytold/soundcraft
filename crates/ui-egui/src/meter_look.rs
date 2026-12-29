//! How the level meters read and look: their type, colours and holds (Preferences › Metering). The mixer measures peaks
//! and mean power; a type says which of them a meter shows, how fast it moves and where its zero is.

use soundcraft_engine::prefs::Prefs;
use std::cell::Cell;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Look {
    /// It shows the mean power, a sine reading as high as its peaks do.
    pub power: bool,
    /// Seconds it takes to come most of the way up; 0 at once.
    pub rise: f32,
    /// How fast it falls, dB a second.
    pub fall: f32,
    /// The level its scale calls 0, dBFS.
    pub zero: f32,
    pub low: f32,
    pub high: f32,
    /// The bar's height goes by the amplitude, not by dB.
    pub linear: bool,
    /// Seconds the highest peak, and the clip light, stay.
    pub hold: f32,
    pub clip_hold: f32,
}

impl Look {
    const PLAIN: Look =
        Look { power: false, rise: 0.0, fall: 26.0, zero: 0.0, low: -12.0, high: -3.0, linear: false, hold: 3.0, clip_hold: f32::INFINITY };

    fn of(prefs: &Prefs, key: &str) -> Self {
        let hold = |key| [3.0, f32::INFINITY, 0.0].get(prefs.choice(key)).copied().unwrap_or(3.0);
        let (low, high) = (prefs.number("meter_low") as f32, prefs.number("meter_high") as f32);
        let plain = Look {
            fall: prefs.number("meter_decay") as f32,
            low: low.min(high - 1.0),
            high,
            hold: hold("peak_hold"),
            clip_hold: hold("clip_hold"),
            ..Self::PLAIN
        };
        // Those with a zero of their own turn yellow there, and red `over` it.
        let at = |zero: f32, over: f32| Look { zero, low: zero, high: zero + over, ..plain };
        // Programme meters: IEC 60268-10, with the time their needle takes to rise and fall.
        let programme = |rise: f32, fall: f32| Look { rise, fall, ..at(-9.0, 3.0) };
        let power = |zero: f32, over: f32| Look { power: true, rise: 0.3, fall: 20.0, ..at(zero, over) };
        match soundcraft_engine::prefs::METERS.get(prefs.choice(key)).copied().unwrap_or_default() {
            "Linear" => Look { linear: true, ..plain },
            "RMS" => Look { power: true, rise: 0.3, ..plain },
            "VU" => power(-18.0, 3.0),
            "Digital VU" => Look { rise: 0.3, fall: 20.0, ..at(-18.0, 6.0) },
            "PPM Digital" => Look { fall: 20.0 / 1.5, ..plain },
            "PPM EBU" => programme(0.01, 24.0 / 2.8),
            "PPM DIN" => programme(0.005, 20.0 / 1.5),
            "PPM Nordic" => programme(0.005, 20.0 / 1.7),
            "PPM BBC" => programme(0.01, 24.0 / 2.8),
            "K-12" => power(-12.0, 4.0),
            "K-14" => power(-14.0, 4.0),
            "K-20" => power(-20.0, 4.0),
            _ => plain,
        }
    }
}

thread_local! {
    /// The looks of the tracks' meters and of the master's, and whether what is drawn now is a master's.
    static LOOKS: Cell<[Look; 2]> = const { Cell::new([Look::PLAIN; 2]) };
    static MASTER: Cell<bool> = const { Cell::new(false) };
}

/// Every frame, before anything is measured or drawn.
pub(crate) fn follow(prefs: &Prefs) {
    let tracks = Look::of(prefs, "track_meters");
    let master = if prefs.on("meters_linked") { tracks } else { Look::of(prefs, "master_meters") };
    LOOKS.set([tracks, master]);
}

/// The look of what is drawn now.
pub(crate) fn now() -> Look {
    of(MASTER.get())
}

pub(crate) fn of(master: bool) -> Look {
    let [tracks, main] = LOOKS.get();
    if master { main } else { tracks }
}

/// Draws a meter as the master's when `master`.
pub(crate) fn drawing<R>(master: bool, draw: impl FnOnce() -> R) -> R {
    let was = MASTER.replace(master);
    let drawn = draw();
    MASTER.set(was);
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_of_its_own_for_the_master_only_when_they_are_not_linked() {
        let mut prefs = Prefs::default();
        let k20 = soundcraft_engine::prefs::METERS.iter().position(|m| *m == "K-20").unwrap() as f64;
        assert!(prefs.set("master_meters", k20));
        follow(&prefs);
        assert_eq!((of(true), of(false)), (Look::PLAIN, Look::PLAIN));
        prefs.set("meters_linked", 0.0);
        follow(&prefs);
        assert_eq!((of(true).zero, of(true).power, of(false)), (-20.0, true, Look::PLAIN));
        drawing(true, || assert_eq!(now(), of(true)));
        follow(&Prefs::default());
    }
}
