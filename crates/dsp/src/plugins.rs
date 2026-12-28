//! The built-in plugins and their registry.

pub mod auto_pan;
pub mod cleanq;
pub mod console;
pub mod convolution;
pub mod daft_mug;
pub mod drums;
pub mod dynamics;
pub mod eq;
pub mod freq_shifter;
pub mod guitar;
pub mod harmonic;
pub mod modulation;
pub mod pitch;
pub mod relay;
pub mod reverb;
pub mod sampler;
pub mod strip;
pub mod synth;
pub mod utility;
pub mod valvra;

use crate::view::PluginView;
use crate::{Plugin, PluginInfo};

/// Every built-in plugin, in menu order.
pub(crate) static REGISTRY: &[&PluginInfo] = &[
    &eq::EQ1_INFO,
    &eq::EQ7_INFO,
    &cleanq::CLEANQ_INFO,
    &dynamics::COMP_INFO,
    &dynamics::GATE_INFO,
    &dynamics::DEESS_INFO,
    &dynamics::MAX_INFO,
    &strip::STRIP_INFO,
    &reverb::ROOM_INFO,
    &reverb::PLATE_INFO,
    &convolution::INFO,
    &modulation::DELAY_INFO,
    &auto_pan::AUTOPAN_INFO,
    &modulation::CHORUS_INFO,
    &modulation::FLANGER_INFO,
    &modulation::PHASER_INFO,
    &modulation::RING_INFO,
    &freq_shifter::FREQ_SHIFTER_INFO,
    &console::INFO,
    &valvra::INFO,
    &guitar::INFO,
    &harmonic::SAT_INFO,
    &harmonic::LOFI_INFO,
    &harmonic::RECT_INFO,
    &harmonic::SUB_INFO,
    &pitch::PITCH_INFO,
    &relay::INFO,
    &utility::SHIFT_INFO,
    &utility::GAIN_INFO,
    &utility::TRIM_INFO,
    &utility::INVERT_INFO,
    &utility::DC_INFO,
    &utility::GEN_INFO,
    &utility::DITHER_INFO,
    &synth::SYNTH_INFO,
    &drums::DRUM_INFO,
    &sampler::SAMPLER_INFO,
    &daft_mug::INFO,
];

/// Constructs an (unprepared) plugin by id.
pub(crate) fn instantiate(id: &str) -> Option<Box<dyn Plugin>> {
    Some(match id {
        "eq_1band" => Box::new(eq::Eq1::new()),
        "eq_7band" => Box::new(eq::Eq7::new()),
        "cleanq" => Box::new(cleanq::CleanQ::new()),
        "compressor" => Box::new(dynamics::Compressor::new()),
        "expander_gate" => Box::new(dynamics::ExpanderGate::new()),
        "de_esser" => Box::new(dynamics::DeEsser::new()),
        "maximizer" => Box::new(dynamics::Maximizer::new()),
        "channel_strip" => Box::new(strip::ChannelStrip::new()),
        "room_reverb" => Box::new(reverb::Reverb::room()),
        "plate_reverb" => Box::new(reverb::Reverb::plate()),
        "ir_reverb" => Box::new(convolution::ConvolutionReverb::new()),
        "mod_delay" => Box::new(modulation::ModDelay::new()),
        "auto_pan" => Box::new(auto_pan::AutoPan::new()),
        "chorus" => Box::new(modulation::ModFx::chorus()),
        "flanger" => Box::new(modulation::ModFx::flanger()),
        "phaser" => Box::new(modulation::Phaser::new()),
        "ring_mod" => Box::new(modulation::RingMod::new()),
        "freq_shifter" => Box::new(freq_shifter::FreqShifter::new()),
        "console_color" => Box::new(console::ConsoleColor::new()),
        "valvra" => Box::new(valvra::Valvra::new()),
        guitar::ID => Box::new(guitar::Guitar::new()),
        "saturator" => Box::new(harmonic::Saturator::new()),
        "lofi" => Box::new(harmonic::LoFi::new()),
        "rectifier" => Box::new(harmonic::Rectifier::new()),
        "subharmonic" => Box::new(harmonic::SubHarmonic::new()),
        "pitch_shifter" => Box::new(pitch::PitchShifter::new()),
        "relay" => Box::new(relay::Relay::new()),
        "time_shift" => Box::new(utility::TimeShift::new()),
        "gain" => Box::new(utility::Gain::new()),
        "trim" => Box::new(utility::Trim::new()),
        "invert" => Box::new(utility::Invert::default()),
        "dc_offset_removal" => Box::new(utility::DcRemoval::new()),
        "signal_generator" => Box::new(utility::SignalGenerator::new()),
        "dither" => Box::new(utility::Dither::new()),
        "subtractive_synth" => Box::new(synth::SubtractiveSynth::new()),
        "drum_synth" => Box::new(drums::DrumSynth::new()),
        "sampler" => Box::new(sampler::Sampler::new()),
        "daft_mug" => Box::new(daft_mug::DaftMug::new()),
        _ => return None,
    })
}

/// What the window of the built-in plugin `id` draws above its parameters.
pub(crate) fn view(id: &str) -> Option<PluginView> {
    Some(match id {
        "eq_7band" => PluginView::Eq(&eq::EQ7_VIEW),
        "eq_1band" => PluginView::Eq(&eq::EQ1_VIEW),
        "cleanq" => PluginView::CleanQ,
        "relay" => PluginView::Relay,
        "daft_mug" => PluginView::DaftMug,
        "valvra" => PluginView::Valvra,
        guitar::ID => PluginView::Guitar,
        _ => return None,
    })
}
