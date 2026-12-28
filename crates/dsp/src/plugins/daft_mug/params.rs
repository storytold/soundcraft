//! Daft Mug's parameters: 85 for each of the 16 pads, then six for all of them.
//!
//! The ids are those of the Daft Mug plug-in (`pad01_gain` … `pad16_rv_wet`, `global_master`), so
//! its presets and kits read as they are. They are permanent: sessions and automation store them.

use super::eq::{EqBand, EqParams, EqType};
use super::fx::{FxParams, SatMode};
use crate::params::{choice, lin, log, toggle};
use crate::{Category, ParamInfo, PluginInfo, Taper, Unit};

/// The pads: four rows of four.
pub const PADS: usize = 16;
/// Bands of a pad's equalizer.
pub const BANDS: usize = 4;
/// The note of the first pad; the others follow it.
pub const FIRST_NOTE: u8 = 36;
/// Parameters of one pad.
pub const PER_PAD: usize = 85;
/// Parameters for all pads.
const GLOBALS: usize = 6;
const TOTAL: usize = PADS * PER_PAD + GLOBALS;

/// How a pad plays.
pub const MODES: &[&str] = &["One Shot", "Gate", "Retrigger", "Loop"];
/// What a band of a pad's equalizer is.
pub const BAND_KINDS: &[&str] = &["Bell", "Low Shelf", "High Shelf", "High Pass", "Low Pass"];
pub const DYNAMICS: &[&str] = &["Off", "Compress", "Expand"];
pub const SATURATIONS: &[&str] = &["Off", "Soft", "Hard", "Tube"];
/// The reverbs a pad can have. The last one plays a response of one's own.
pub const REVERBS: &[&str] = &["None", "Plate", "Hall", "Stadium", "SFX", "Custom"];
pub const STEALING: &[&str] = &["Cut the Oldest", "Cut the Quietest", "Ignore the New Note"];

// Places in a pad's parameters.
pub(super) const GAIN: usize = 0;
pub(super) const PITCH: usize = 1;
pub(super) const PAN: usize = 2;
pub(super) const MODE: usize = 3;
pub(super) const NOTE: usize = 4;
pub(super) const VELOCITY: usize = 5;
pub(super) const START: usize = 6;
pub(super) const END: usize = 7;
pub(super) const ATTACK: usize = 8;
pub(super) const DECAY: usize = 9;
pub(super) const SUSTAIN: usize = 10;
pub(super) const RELEASE: usize = 11;
pub(super) const FADE_IN: usize = 12;
pub(super) const FADE_OUT: usize = 13;
pub(super) const REVERSE: usize = 14;
pub(super) const CURVE: usize = 15;
pub(super) const LOOP_START: usize = 16;
pub(super) const LOOP_FADE: usize = 17;
pub(super) const CHOKE: usize = 18;
pub(super) const CHROMATIC: usize = 19;
pub(super) const EQ_ON: usize = 20;
/// The first band's parameters begin here, twelve for each.
pub(super) const EQ: usize = 21;
pub(super) const PER_BAND: usize = 12;
pub(super) const FX: usize = 69;
pub(super) const REVERB: usize = 83;
pub(super) const REVERB_WET: usize = 84;
// Places in the parameters for all pads.
pub(super) const VOICES: usize = PADS * PER_PAD;
pub(super) const VOICES_PER_PAD: usize = VOICES + 1;
pub(super) const STEAL: usize = VOICES + 2;
pub(super) const MASTER: usize = VOICES + 3;
pub(super) const LIMITER: usize = VOICES + 4;
pub(super) const CEILING: usize = VOICES + 5;

/// A time, with more of the control's travel for the short ones: `max` times the travel to the power 2.5.
const fn ms(id: &'static str, name: &'static str, min: f32, max: f32, default: f32, curve: &'static [f32]) -> ParamInfo {
    ParamInfo { id, name, min, max, default, unit: Unit::Ms, taper: Taper::Curve(curve), choices: &[], automatable: true }
}

/// Eleven points of `min + (max - min) * t^2.5`.
macro_rules! curve {
    ($min:expr, $max:expr) => {{
        const SHAPE: [f32; 11] = [0.0, 0.003_162, 0.017_889, 0.049_295, 0.101_193, 0.176_777, 0.278_855, 0.409_963, 0.572_433, 0.768_433, 1.0];
        const POINTS: [f32; 11] = {
            let mut out = [0.0; 11];
            let mut i = 0;
            while i < 11 {
                out[i] = $min + ($max - $min) * SHAPE[i];
                i += 1;
            }
            out[10] = $max;
            out
        };
        &POINTS
    }};
}

macro_rules! band {
    ($pad:literal, $band:literal, $kind:expr, $freq:expr, $q:expr) => {
        [
            toggle(concat!("pad", $pad, "_eq", $band, "_on"), concat!("Pad ", $pad, " EQ ", $band, " On"), true),
            choice(concat!("pad", $pad, "_eq", $band, "_type"), concat!("Pad ", $pad, " EQ ", $band, " Type"), BAND_KINDS, $kind),
            log(concat!("pad", $pad, "_eq", $band, "_freq"), concat!("Pad ", $pad, " EQ ", $band, " Frequency"), 20.0, 20_000.0, $freq, Unit::Hz),
            lin(concat!("pad", $pad, "_eq", $band, "_gain"), concat!("Pad ", $pad, " EQ ", $band, " Gain"), -18.0, 18.0, 0.0, Unit::Db),
            log(concat!("pad", $pad, "_eq", $band, "_q"), concat!("Pad ", $pad, " EQ ", $band, " Q"), 0.1, 10.0, $q, Unit::None),
            choice(concat!("pad", $pad, "_eq", $band, "_dyn"), concat!("Pad ", $pad, " EQ ", $band, " Dynamics"), DYNAMICS, 0),
            lin(concat!("pad", $pad, "_eq", $band, "_thr"), concat!("Pad ", $pad, " EQ ", $band, " Threshold"), -60.0, 0.0, -24.0, Unit::Db),
            log(concat!("pad", $pad, "_eq", $band, "_ratio"), concat!("Pad ", $pad, " EQ ", $band, " Ratio"), 1.0, 20.0, 4.0, Unit::Ratio),
            log(concat!("pad", $pad, "_eq", $band, "_att"), concat!("Pad ", $pad, " EQ ", $band, " Attack"), 0.1, 200.0, 10.0, Unit::Ms),
            log(concat!("pad", $pad, "_eq", $band, "_rel"), concat!("Pad ", $pad, " EQ ", $band, " Release"), 5.0, 2000.0, 100.0, Unit::Ms),
            lin(concat!("pad", $pad, "_eq", $band, "_knee"), concat!("Pad ", $pad, " EQ ", $band, " Knee"), 0.0, 24.0, 6.0, Unit::Db),
            lin(concat!("pad", $pad, "_eq", $band, "_range"), concat!("Pad ", $pad, " EQ ", $band, " Range"), 1.0, 24.0, 12.0, Unit::Db),
        ]
    };
}

macro_rules! pad {
    ($pad:literal, $note:expr) => {
        PadTable {
            sound: [
                lin(concat!("pad", $pad, "_gain"), concat!("Pad ", $pad, " Volume"), -60.0, 12.0, 0.0, Unit::Db),
                lin(concat!("pad", $pad, "_pitch"), concat!("Pad ", $pad, " Pitch"), -24.0, 24.0, 0.0, Unit::Semitones),
                lin(concat!("pad", $pad, "_pan"), concat!("Pad ", $pad, " Pan"), -1.0, 1.0, 0.0, Unit::None),
                choice(concat!("pad", $pad, "_mode"), concat!("Pad ", $pad, " Mode"), MODES, 0),
                lin(concat!("pad", $pad, "_note"), concat!("Pad ", $pad, " MIDI Note"), 0.0, 127.0, $note, Unit::None),
                lin(concat!("pad", $pad, "_velsens"), concat!("Pad ", $pad, " Velocity Sens"), 0.0, 1.0, 1.0, Unit::None),
                lin(concat!("pad", $pad, "_start"), concat!("Pad ", $pad, " Start"), 0.0, 1.0, 0.0, Unit::None),
                lin(concat!("pad", $pad, "_end"), concat!("Pad ", $pad, " End"), 0.0, 1.0, 1.0, Unit::None),
                ms(concat!("pad", $pad, "_attack"), concat!("Pad ", $pad, " Attack"), 0.0, 2000.0, 0.0, curve!(0.0, 2000.0)),
                ms(concat!("pad", $pad, "_decay"), concat!("Pad ", $pad, " Decay"), 0.0, 5000.0, 0.0, curve!(0.0, 5000.0)),
                lin(concat!("pad", $pad, "_sustain"), concat!("Pad ", $pad, " Sustain"), 0.0, 1.0, 1.0, Unit::None),
                ms(concat!("pad", $pad, "_release"), concat!("Pad ", $pad, " Release"), 1.0, 5000.0, 15.0, curve!(1.0, 5000.0)),
                ms(concat!("pad", $pad, "_fadein"), concat!("Pad ", $pad, " Fade In"), 0.0, 2000.0, 0.0, curve!(0.0, 2000.0)),
                ms(concat!("pad", $pad, "_fadeout"), concat!("Pad ", $pad, " Fade Out"), 0.0, 2000.0, 0.0, curve!(0.0, 2000.0)),
                toggle(concat!("pad", $pad, "_reverse"), concat!("Pad ", $pad, " Reverse"), false),
                lin(concat!("pad", $pad, "_velcurve"), concat!("Pad ", $pad, " Velocity Curve"), -1.0, 1.0, 0.0, Unit::None),
                lin(concat!("pad", $pad, "_loopstart"), concat!("Pad ", $pad, " Loop Start"), 0.0, 0.95, 0.0, Unit::None),
                ms(concat!("pad", $pad, "_loopfade"), concat!("Pad ", $pad, " Loop Crossfade"), 0.0, 2000.0, 10.0, curve!(0.0, 2000.0)),
                lin(concat!("pad", $pad, "_choke"), concat!("Pad ", $pad, " Choke Group"), 0.0, 8.0, 0.0, Unit::None),
                toggle(concat!("pad", $pad, "_chromatic"), concat!("Pad ", $pad, " Chromatic"), false),
                toggle(concat!("pad", $pad, "_eq_on"), concat!("Pad ", $pad, " EQ On"), true),
            ],
            bands: [
                band!($pad, "1", 1, 80.0, 0.71),
                band!($pad, "2", 0, 400.0, 1.0),
                band!($pad, "3", 0, 2500.0, 1.0),
                band!($pad, "4", 2, 8000.0, 0.71),
            ],
            effects: [
                choice(concat!("pad", $pad, "_fx_sat_mode"), concat!("Pad ", $pad, " Saturation"), SATURATIONS, 0),
                lin(concat!("pad", $pad, "_fx_sat_drive"), concat!("Pad ", $pad, " Saturation Drive"), 0.0, 24.0, 6.0, Unit::Db),
                lin(concat!("pad", $pad, "_fx_sat_out"), concat!("Pad ", $pad, " Saturation Output"), -12.0, 12.0, 0.0, Unit::Db),
                lin(concat!("pad", $pad, "_fx_sat_mix"), concat!("Pad ", $pad, " Saturation Mix"), 0.0, 100.0, 100.0, Unit::Percent),
                lin(concat!("pad", $pad, "_fx_crush_bits"), concat!("Pad ", $pad, " Bitcrusher Bits"), 1.0, 16.0, 16.0, Unit::None),
                lin(concat!("pad", $pad, "_fx_crush_rate"), concat!("Pad ", $pad, " Bitcrusher Rate"), 1.0, 32.0, 1.0, Unit::None),
                lin(concat!("pad", $pad, "_fx_crush_mix"), concat!("Pad ", $pad, " Bitcrusher Mix"), 0.0, 100.0, 0.0, Unit::Percent),
                lin(concat!("pad", $pad, "_fx_chorus_mix"), concat!("Pad ", $pad, " Chorus Mix"), 0.0, 100.0, 0.0, Unit::Percent),
                log(concat!("pad", $pad, "_fx_chorus_rate"), concat!("Pad ", $pad, " Chorus Rate"), 0.1, 5.0, 0.8, Unit::Hz),
                lin(concat!("pad", $pad, "_fx_chorus_depth"), concat!("Pad ", $pad, " Chorus Depth"), 0.0, 100.0, 50.0, Unit::Percent),
                lin(concat!("pad", $pad, "_fx_delay_mix"), concat!("Pad ", $pad, " Delay Mix"), 0.0, 100.0, 0.0, Unit::Percent),
                log(concat!("pad", $pad, "_fx_delay_time"), concat!("Pad ", $pad, " Delay Time"), 10.0, 1000.0, 250.0, Unit::Ms),
                lin(concat!("pad", $pad, "_fx_delay_fb"), concat!("Pad ", $pad, " Delay Feedback"), 0.0, 95.0, 35.0, Unit::Percent),
                toggle(concat!("pad", $pad, "_fx_delay_pp"), concat!("Pad ", $pad, " Delay Ping-Pong"), false),
            ],
            reverb: [
                choice(concat!("pad", $pad, "_rv_type"), concat!("Pad ", $pad, " Reverb"), REVERBS, 0),
                lin(concat!("pad", $pad, "_rv_wet"), concat!("Pad ", $pad, " Reverb Level"), 0.0, 100.0, 30.0, Unit::Percent),
            ],
        }
    };
}

struct PadTable {
    sound: [ParamInfo; EQ],
    bands: [[ParamInfo; PER_BAND]; BANDS],
    effects: [ParamInfo; REVERB - FX],
    reverb: [ParamInfo; 2],
}

const fn copy(p: &ParamInfo) -> ParamInfo {
    ParamInfo {
        id: p.id,
        name: p.name,
        min: p.min,
        max: p.max,
        default: p.default,
        unit: p.unit,
        taper: p.taper,
        choices: p.choices,
        automatable: p.automatable,
    }
}

static TABLES: [PadTable; PADS] = [
    pad!("01", 36.0),
    pad!("02", 37.0),
    pad!("03", 38.0),
    pad!("04", 39.0),
    pad!("05", 40.0),
    pad!("06", 41.0),
    pad!("07", 42.0),
    pad!("08", 43.0),
    pad!("09", 44.0),
    pad!("10", 45.0),
    pad!("11", 46.0),
    pad!("12", 47.0),
    pad!("13", 48.0),
    pad!("14", 49.0),
    pad!("15", 50.0),
    pad!("16", 51.0),
];

const SHARED: [ParamInfo; GLOBALS] = [
    lin("global_maxvoices", "Max Voices", 1.0, 32.0, 32.0, Unit::None),
    lin("global_voicesperpad", "Voices Per Pad", 1.0, 8.0, 8.0, Unit::None),
    choice("global_steal", "Voice Stealing", STEALING, 0),
    lin("global_master", "Master Volume", -60.0, 12.0, 0.0, Unit::Db),
    toggle("global_limiter", "Limiter", true),
    lin("global_ceiling", "Limiter Ceiling", -12.0, 0.0, -0.3, Unit::Db),
];

const fn table() -> [ParamInfo; TOTAL] {
    const TABLE: &[PadTable; PADS] = &TABLES;
    const ALL: &[ParamInfo; GLOBALS] = &SHARED;
    let mut out = [const { lin("", "", 0.0, 1.0, 0.0, Unit::None) }; TOTAL];
    let mut i = 0;
    while i < TOTAL {
        let (pad, k) = (i / PER_PAD, i % PER_PAD);
        out[i] = copy(if pad >= PADS {
            &ALL[i - VOICES]
        } else if k < EQ {
            &TABLE[pad].sound[k]
        } else if k < FX {
            &TABLE[pad].bands[(k - EQ) / PER_BAND][(k - EQ) % PER_BAND]
        } else if k < REVERB {
            &TABLE[pad].effects[k - FX]
        } else {
            &TABLE[pad].reverb[k - REVERB]
        });
        i += 1;
    }
    out
}

pub(super) static PARAMS: [ParamInfo; TOTAL] = table();

pub static INFO: PluginInfo = PluginInfo {
    id: "daft_mug",
    name: "Daft Mug",
    short_name: "DaftMug",
    category: Category::Instrument,
    params: &PARAMS,
    is_instrument: true,
    audiosuite: false,
};

/// Whether a parameter only takes whole numbers (a note, a count, a group).
pub fn whole(id: &str) -> bool {
    id == "global_maxvoices" || id == "global_voicesperpad" || pad_of(id).is_some_and(|(_, what)| what == "note" || what == "choke")
}

/// The pad a parameter id is about, from 0, and what of it.
pub fn pad_of(id: &str) -> Option<(usize, &str)> {
    let rest = id.strip_prefix("pad")?;
    let (number, what) = rest.split_once('_')?;
    let pad = number.parse::<usize>().ok().filter(|n| number.len() == 2 && (1..=PADS).contains(n))?;
    Some((pad - 1, what))
}

/// Pad `pad`'s parameters (from 0), in the order of the table.
pub fn pad_params(pad: usize) -> &'static [ParamInfo] {
    let at = pad.min(PADS - 1) * PER_PAD;
    PARAMS.get(at..at + PER_PAD).unwrap_or_default()
}

/// Pad `pad`'s parameter `what` (`gain`, `eq1_freq`, …).
pub fn pad_param(pad: usize, what: &str) -> Option<&'static ParamInfo> {
    if pad >= PADS {
        return None;
    }
    pad_params(pad).iter().find(|p| p.id.get(6..) == Some(what))
}

/// Where the parameter `id` is in the table. Looks through one pad's, not all.
pub(super) fn index_of(id: &str) -> Option<usize> {
    let (from, to) = match pad_of(id) {
        Some((pad, _)) => (pad * PER_PAD, (pad + 1) * PER_PAD),
        None => (VOICES, TOTAL),
    };
    PARAMS.get(from..to)?.iter().position(|p| p.id == id).map(|k| from + k)
}

/// How a pad plays its sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayMode {
    /// To the end, whatever the key does.
    #[default]
    OneShot,
    /// While the key is down.
    Gate,
    /// To the end; a new hit cuts the one before.
    Retrigger,
    /// Round and round while the key is down.
    Loop,
}

/// Which voice goes when there are too many.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Stealing {
    #[default]
    Oldest,
    Quietest,
    IgnoreNew,
}

/// The sound of one pad, as the engine reads it.
#[derive(Debug, Clone, Copy)]
pub(super) struct PadParams {
    pub gain_db: f32,
    pub pitch: f32,
    pub pan: f32,
    pub mode: PlayMode,
    pub note: i32,
    pub velocity: f32,
    pub velocity_curve: f32,
    pub start: f32,
    pub end: f32,
    pub reverse: bool,
    pub loop_start: f32,
    pub loop_fade: f32,
    pub choke: u8,
    pub chromatic: bool,
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    pub fade_in: f32,
    pub fade_out: f32,
    /// The least time a hit takes to rise, against clicks.
    pub declick: f32,
    pub reverb_wet: f32,
    pub fx: FxParams,
    pub eq: EqParams,
}

impl PadParams {
    /// Pad `pad`'s parameters out of all of them.
    pub(super) fn read(values: &[f32], pad: usize) -> Self {
        let base = pad * PER_PAD;
        let v = |k: usize| values.get(base + k).copied().unwrap_or(0.0);
        let on = |k: usize| v(k) >= 0.5;
        let index = |k: usize| v(k).round().max(0.0) as usize;
        let secs = |k: usize| v(k) * 0.001;
        let part = |k: usize| v(k) * 0.01;
        Self {
            gain_db: v(GAIN),
            pitch: v(PITCH),
            pan: v(PAN),
            mode: match index(MODE) {
                1 => PlayMode::Gate,
                2 => PlayMode::Retrigger,
                3 => PlayMode::Loop,
                _ => PlayMode::OneShot,
            },
            note: v(NOTE).round() as i32,
            velocity: v(VELOCITY),
            velocity_curve: v(CURVE),
            start: v(START),
            end: v(END),
            reverse: on(REVERSE),
            loop_start: v(LOOP_START),
            loop_fade: secs(LOOP_FADE),
            choke: index(CHOKE) as u8,
            chromatic: on(CHROMATIC),
            attack: secs(ATTACK),
            decay: secs(DECAY),
            sustain: v(SUSTAIN),
            release: secs(RELEASE),
            fade_in: secs(FADE_IN),
            fade_out: secs(FADE_OUT),
            declick: 0.0015,
            reverb_wet: if index(REVERB) > 0 { part(REVERB_WET) } else { 0.0 },
            fx: FxParams {
                saturation: match index(FX) {
                    1 => SatMode::Soft,
                    2 => SatMode::Hard,
                    3 => SatMode::Tube,
                    _ => SatMode::Off,
                },
                drive_db: v(FX + 1),
                out_db: v(FX + 2),
                sat_mix: part(FX + 3),
                crush_bits: v(FX + 4),
                crush_rate: v(FX + 5),
                crush_mix: part(FX + 6),
                chorus_mix: part(FX + 7),
                chorus_hz: v(FX + 8),
                chorus_depth: part(FX + 9),
                delay_mix: part(FX + 10),
                delay_ms: v(FX + 11),
                feedback: part(FX + 12),
                ping_pong: on(FX + 13),
            },
            eq: EqParams { on: on(EQ_ON), solo: None, bands: std::array::from_fn(|b| read_band(&v, EQ + b * PER_BAND)) },
        }
    }
}

pub(super) fn read_band(v: &impl Fn(usize) -> f32, at: usize) -> EqBand {
    EqBand {
        on: v(at) >= 0.5,
        kind: EqType::of(v(at + 1)),
        freq: v(at + 2),
        gain_db: v(at + 3),
        q: v(at + 4),
        dynamics: v(at + 5).round().clamp(0.0, 2.0) as u8,
        threshold_db: v(at + 6),
        ratio: v(at + 7),
        attack_ms: v(at + 8),
        release_ms: v(at + 9),
        knee_db: v(at + 10),
        range_db: v(at + 11),
    }
}
