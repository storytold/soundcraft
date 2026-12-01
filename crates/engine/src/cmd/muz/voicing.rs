//! Small native audition patches, not replicas of the source instrument or a plugin lookup.
use super::{AUDITION_INSTRUMENT, Insert};

pub(super) struct Patch {
    pub(super) name: &'static str,
    params: &'static [(&'static str, f32)],
}

impl Patch {
    pub(super) fn instrument(&self) -> Insert {
        let mut insert = Insert::new(AUDITION_INSTRUMENT);
        if !self.params.is_empty() {
            insert.preset = self.name.into();
            insert.params.extend(self.params.iter().map(|&(key, value)| (key.into(), value)));
        }
        insert
    }
}

pub(super) fn resolve(label: &str) -> Patch {
    match label {
        "bell" => Patch {
            name: "Bell",
            params: &[
                ("osc1_wave", 2.),
                ("osc2_wave", 2.),
                ("osc2_semitones", 19.),
                ("osc_mix", 24.),
                ("osc2_detune", 0.),
                ("cutoff", 9300.),
                ("amp_attack", 2.),
                ("amp_decay", 1050.),
                ("amp_sustain", 4.),
                ("amp_release", 650.),
            ],
        },
        "pad" => Patch {
            name: "Pad",
            params: &[
                ("osc1_wave", 0.),
                ("osc2_wave", 3.),
                ("osc2_detune", -11.),
                ("osc_mix", 42.),
                ("cutoff", 1350.),
                ("amp_attack", 145.),
                ("amp_decay", 650.),
                ("amp_sustain", 76.),
                ("amp_release", 850.),
                ("filter_attack", 230.),
            ],
        },
        "pulse-bass" => Patch {
            name: "Pulse bass",
            params: &[
                ("osc1_wave", 1.),
                ("osc2_wave", 2.),
                ("osc2_semitones", -12.),
                ("osc_mix", 28.),
                ("cutoff", 670.),
                ("resonance", 22.),
                ("filter_env_amount", 50.),
                ("filter_decay", 135.),
                ("amp_attack", 2.),
                ("amp_decay", 180.),
                ("amp_sustain", 53.),
                ("amp_release", 65.),
            ],
        },
        "glass-lead" => Patch {
            name: "Glass lead",
            params: &[
                ("osc1_wave", 3.),
                ("osc2_wave", 2.),
                ("osc2_semitones", 12.),
                ("osc_mix", 30.),
                ("osc2_detune", 5.),
                ("cutoff", 5600.),
                ("amp_attack", 6.),
                ("amp_decay", 230.),
                ("amp_sustain", 62.),
                ("amp_release", 200.),
            ],
        },
        _ => Patch { name: "Default", params: &[] },
    }
}
