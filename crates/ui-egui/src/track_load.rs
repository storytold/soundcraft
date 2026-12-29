//! Which tracks take the most processing: what Window › System Usage lists and `ui.audio_load` returns as `tracks`.

use serde_json::{Value, json};
use soundcraft_model::{Session, TrackId};
use soundcraft_playback::MeterSnapshot;
use std::collections::HashMap;

/// Seconds of audio after which a reading counts about a third of what a new one does.
const WINDOW: f32 = 2.0;

/// The load of every track over the last seconds played.
#[derive(Default)]
pub struct TrackLoads(HashMap<TrackId, Load>);

#[derive(Clone, Copy, Default)]
struct Load {
    spent: f32,
    audio: f32,
    peak: f32,
    helper: bool,
}

/// One track's load, as shares of one processor core's time.
pub struct TrackLoad {
    pub track: TrackId,
    pub name: String,
    pub average: f32,
    /// The heaviest block of late.
    pub peak: f32,
    /// Another core renders it ahead of the audio thread.
    pub helper: bool,
}

impl TrackLoads {
    /// Takes in what was played since the last call, or nothing when `played` isn't `fresh`: those readings were taken
    /// in before. Readings are kept while nothing plays.
    pub fn note(&mut self, fresh: bool, played: &MeterSnapshot) {
        if !fresh {
            return;
        }
        self.0.retain(|id, _| played.tracks.contains_key(id));
        for (id, cost) in played.tracks.iter().map(|(id, m)| (id, m.cost)).filter(|(_, c)| c.audio > 0.0) {
            let load = self.0.entry(*id).or_default();
            let kept = (-cost.audio / WINDOW).exp();
            *load = Load {
                spent: load.spent * kept + cost.spent,
                audio: load.audio * kept + cost.audio,
                peak: (load.peak * kept).max(cost.peak),
                helper: cost.helper,
            };
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The heaviest track first. Inactive tracks render nothing and are left out.
    pub fn heaviest(&self, s: &Session) -> Vec<TrackLoad> {
        let mut all: Vec<TrackLoad> = s
            .tracks
            .iter()
            .filter(|t| !t.inactive)
            .filter_map(|t| {
                let load = self.0.get(&t.id)?;
                Some(TrackLoad { track: t.id, name: t.name.clone(), average: load.spent / load.audio, peak: load.peak, helper: load.helper })
            })
            .collect();
        all.sort_by(|a, b| b.average.total_cmp(&a.average));
        all
    }

    pub fn json(&self, s: &Session) -> Value {
        let one = |t: TrackLoad| json!({"track": t.track, "name": t.name, "average": t.average, "peak": t.peak, "helper": t.helper});
        self.heaviest(s).into_iter().map(one).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_mix::{Cost, StripMeter};
    use soundcraft_model::{ChannelFormat, TrackKind};

    #[test]
    fn the_heaviest_track_comes_first_until_it_gets_lighter_or_inactive() {
        let mut s = Session::default();
        let [a, b] = ["A", "B"].map(|n| s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(n)));
        let mut loads = TrackLoads::default();
        let play = |loads: &mut TrackLoads, spent: [f32; 2]| {
            let mut played = MeterSnapshot::default();
            for (id, spent) in [a, b].into_iter().zip(spent) {
                let cost = Cost { spent, audio: 1.0, peak: spent, helper: false };
                played.tracks.insert(id, StripMeter { cost, ..StripMeter::default() });
            }
            loads.note(true, &played);
        };
        let order = |loads: &TrackLoads, s: &Session| loads.heaviest(s).iter().map(|t| t.track).collect::<Vec<_>>();
        play(&mut loads, [0.2, 0.1]);
        assert_eq!(order(&loads, &s), [a, b]);
        (0..20).for_each(|_| play(&mut loads, [0.0, 0.1]));
        assert_eq!(order(&loads, &s), [b, a], "what was long ago no longer counts");
        let mut stopped = MeterSnapshot::default();
        stopped.tracks.extend([a, b].map(|id| (id, StripMeter::default())));
        loads.note(true, &stopped);
        assert_eq!(order(&loads, &s), [b, a], "a stop keeps the readings");
        s.track_mut(b).unwrap().inactive = true;
        assert_eq!(order(&loads, &s), [a]);
    }
}
