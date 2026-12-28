//! The rigs that come with the app, to start from.

use super::rig::{Node, Rig};

pub const AMP: &str = "1460a632-6690-4fef-ac6d-6432e3b983f8";
pub const CABINET: &str = "27e0eaa3-b023-4b5a-b783-cce65254c0d3";
pub const NAM_AMP: &str = "49ea214c-91e6-41f9-bd27-ad6eec0ae90a";
pub const NAM_BLEND: &str = "8a22c0f8-413b-42c1-b9ba-d543cf011d9e";
pub const IR_CABINET: &str = "94fa2577-e904-43b8-968b-9c569c511160";
const GATE: &str = "e8388de1-d262-4123-a123-8dbc56f657bc";
const OVERDRIVE: &str = "fa9e05a8-168a-4293-aa91-6b770de3da1d";
const DISTORTION: &str = "686773c9-30ac-4f33-b0f8-9222146d45b1";
const FUZZ: &str = "3a38b19c-1d97-4989-b5bb-12bcc59d1e6b";
const COMPRESSOR: &str = "9651c79e-6530-4c23-9150-aa4c0ff2f1d8";
const CHORUS: &str = "decdd132-029a-46a5-a362-edcde007a450";
const TREMOLO: &str = "c9debb02-d7e7-43e3-8330-b387be46dcf4";
const DELAY: &str = "673d3e7a-e9ef-4c5d-a4c4-619dff3355ed";
const TAPE: &str = "c46cecdc-d800-416e-a9cf-b9a13bd3ab35";
const SPRING: &str = "0df83b32-23d0-4530-a50e-e0824a5ccf01";
const PLATE: &str = "7f26f70f-ba8f-4810-b68f-40d0f83bd389";
const AMBIENT: &str = "b3f5445e-0cb9-43a3-ac2f-9216fb8e42dc";

type Step = (&'static str, bool, &'static [(&'static str, f64)]);

pub struct Ready {
    pub name: &'static str,
    pub group: &'static str,
    steps: &'static [Step],
}

impl Ready {
    pub fn rig(&self) -> Rig {
        let node = |(i, (kind, on, params)): (usize, &Step)| Node {
            id: i as u32 + 1,
            kind: (*kind).into(),
            on: *on,
            params: params.iter().map(|(id, v)| ((*id).to_owned(), *v)).collect(),
            files: Vec::new(),
        };
        Rig { nodes: self.steps.iter().enumerate().map(node).collect() }
    }
}

/// What a new insert starts as.
pub fn first() -> Rig {
    RIGS[0].rig()
}

pub static RIGS: [Ready; 9] = [
    Ready {
        name: "Crunch",
        group: "Guitar",
        steps: &[
            (GATE, true, &[("threshold", -62.0)]),
            (OVERDRIVE, false, &[("drive", 0.35)]),
            (AMP, true, &[("output", -5.0), ("gain", 0.4), ("stageCount", 2.0), ("contour", 0.1)]),
            (CABINET, true, &[("cabinet", 3.0)]),
            (DELAY, false, &[("time", 380.0), ("mix", 0.2)]),
            (PLATE, true, &[("decay", 1.4), ("mix", 0.14)]),
        ],
    },
    Ready {
        name: "Clean",
        group: "Guitar",
        steps: &[
            (COMPRESSOR, true, &[("threshold", -26.0), ("ratio", 2.5), ("makeup", 3.0)]),
            (AMP, true, &[("output", -2.0), ("gain", 0.08), ("stageCount", 1.0), ("bright", 1.0), ("contour", 0.1), ("bass", 0.45)]),
            (CABINET, true, &[("cabinet", 2.0)]),
            (SPRING, true, &[("mix", 0.16)]),
        ],
    },
    Ready {
        name: "Clean Chorus",
        group: "Guitar",
        steps: &[
            (COMPRESSOR, true, &[("threshold", -28.0), ("ratio", 3.0), ("makeup", 4.0)]),
            (AMP, true, &[("output", 2.0), ("gain", 0.06), ("stageCount", 1.0), ("bright", 1.0)]),
            (CABINET, true, &[("cabinet", 2.0)]),
            (CHORUS, true, &[("rate", 0.8), ("depth", 3.0), ("mix", 0.4)]),
            (DELAY, true, &[("time", 420.0), ("mix", 0.18), ("feedback", 0.3)]),
            (PLATE, true, &[("decay", 2.2), ("mix", 0.2)]),
        ],
    },
    Ready {
        name: "Surf",
        group: "Guitar",
        steps: &[
            (AMP, true, &[("gain", 0.15), ("stageCount", 1.0), ("bright", 1.0), ("treble", 0.6)]),
            (CABINET, true, &[("cabinet", 1.0)]),
            (TREMOLO, true, &[("rate", 5.5), ("depth", 0.45)]),
            (SPRING, true, &[("decay", 0.6), ("mix", 0.35), ("drive", 0.25)]),
        ],
    },
    Ready {
        name: "Lead",
        group: "Guitar",
        steps: &[
            (GATE, true, &[("threshold", -58.0)]),
            (OVERDRIVE, true, &[("drive", 0.3), ("level", 3.0)]),
            (AMP, true, &[("output", -6.0), ("gain", 0.6), ("stageCount", 3.0), ("middle", 0.65)]),
            (CABINET, true, &[("cabinet", 0.0)]),
            (TAPE, true, &[("time", 430.0), ("feedback", 0.3), ("mix", 0.2)]),
            (PLATE, true, &[("decay", 2.0), ("mix", 0.18)]),
        ],
    },
    Ready {
        name: "Metal Rhythm",
        group: "Guitar",
        steps: &[
            (GATE, true, &[("threshold", -52.0), ("release", 30.0), ("hold", 20.0)]),
            (OVERDRIVE, true, &[("drive", 0.05), ("tone", 0.6), ("bass", 0.3), ("level", 6.0)]),
            (AMP, true, &[("output", -6.0), ("voice", 1.0), ("gain", 0.7), ("stageCount", 4.0), ("contour", 0.35), ("middle", 0.4)]),
            (CABINET, true, &[("cabinet", 0.0), ("presence", 0.6)]),
        ],
    },
    Ready {
        name: "Fuzz Wall",
        group: "Guitar",
        steps: &[
            (GATE, true, &[("threshold", -56.0)]),
            (FUZZ, true, &[("model", 1.0), ("drive", 0.75)]),
            (AMP, true, &[("output", -10.0), ("gain", 0.2), ("stageCount", 1.0)]),
            (CABINET, true, &[("cabinet", 0.0)]),
            (PLATE, true, &[("decay", 1.8), ("mix", 0.12)]),
        ],
    },
    Ready {
        name: "Ambient",
        group: "Guitar",
        steps: &[
            (COMPRESSOR, true, &[("threshold", -28.0), ("ratio", 3.0), ("makeup", 4.0)]),
            (AMP, true, &[("output", 6.0), ("gain", 0.1), ("stageCount", 1.0)]),
            (CABINET, true, &[("cabinet", 2.0)]),
            (CHORUS, true, &[("mix", 0.25)]),
            (DELAY, true, &[("time", 520.0), ("feedback", 0.5), ("mix", 0.35), ("stereoMode", 1.0)]),
            (AMBIENT, true, &[("mix", 0.4)]),
        ],
    },
    Ready {
        name: "Driven Bass",
        group: "Bass",
        steps: &[
            (COMPRESSOR, true, &[("threshold", -24.0), ("ratio", 4.0), ("makeup", 4.0)]),
            (DISTORTION, true, &[("drive", 0.25), ("mix", 0.35), ("tight", 0.3)]),
            (AMP, true, &[("output", -8.0), ("gain", 0.12), ("stageCount", 1.0), ("bass", 0.65)]),
            (CABINET, true, &[("cabinet", 4.0), ("bass", 0.65), ("size", 0.8)]),
        ],
    },
];
