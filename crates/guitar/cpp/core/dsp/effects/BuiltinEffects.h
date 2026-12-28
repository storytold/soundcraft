#pragma once

// Orion-Studio: without the composite and WebAssembly effects, which need the original's graph and library.

#include <mutex>

// Include all effect implementations
#include "dsp/EffectProcessor.h"
#include "dsp/EffectGuids.h"
#include "dsp/effects/GainEffect.h"
#include "dsp/effects/MultibandCompressorEffect.h"
#include "dsp/effects/MultibandDistortionEffect.h"
#include "dsp/effects/MultibandGateEffect.h"
#include "dsp/effects/NoiseGateEffect.h"
#include "dsp/effects/NoiseReductionEffect.h"
#include "dsp/effects/ParametricEQEffect.h"
#include "dsp/effects/PickupMatchEffect.h"
#include "dsp/effects/PitchTrackingEqEffect.h"
#include "dsp/effects/GraphicEQEffect.h"
#include "dsp/effects/DelayEffect.h"
#include "dsp/effects/TapeDelayEffect.h"
#include "dsp/effects/AnalogDelayEffect.h"
#include "dsp/effects/DoublerEffect.h"
#include "dsp/effects/HarmonizerEffect.h"
#include "dsp/effects/HybridTransposeEffect.h"
#include "dsp/effects/PitchShiftEffect.h"
#include "dsp/effects/StftTransposeEffect.h"
#include "dsp/effects/TransposeEffect.h"
#include "dsp/effects/ReverbEffect.h"
#include "dsp/effects/SpringReverbEffect.h"
#include "dsp/effects/AmbientReverbEffect.h"
#include "dsp/reverb/PlateReverbEffect.h"
#include "dsp/reverb/HallReverbEffect.h"
#include "dsp/reverb/LoFiReverbEffect.h"
#include "dsp/reverb/ReverseReverbEffect.h"
#include "dsp/reverb/VerbalEffect.h"
#include "dsp/effects/CompressorEffect.h"
#include "dsp/effects/OverdriveEffect.h"
#include "dsp/effects/DistortionEffect.h"
#include "dsp/effects/FuzzEffect.h"
#include "dsp/effects/BuiltinAmpEffect.h"
#include "dsp/effects/ChorusEffect.h"
#include "dsp/effects/FlangerEffect.h"
#include "dsp/effects/PhaserEffect.h"
#include "dsp/effects/TremoloEffect.h"
#include "dsp/effects/RotaryEffect.h"
#include "dsp/effects/VibeEffect.h"
#include "dsp/effects/RingModEffect.h"
#include "dsp/effects/DispersalEffect.h"
#include "dsp/effects/WahEffect.h"
#include "dsp/effects/Spatial3DEffect.h"
#include "dsp/effects/OctaveEffect.h"
#include "dsp/effects/SynthSawEffect.h"
#include "dsp/effects/GuitarToMidiEffect.h"
#include "dsp/effects/AutoArpEffect.h"
#include "dsp/effects/LimiterEffect.h"
#include "dsp/effects/OptimizedNAMAmpEffect.h"
#include "dsp/effects/OptimizedNAMFXEffect.h"
#include "dsp/effects/MultiModelNAMAmpEffect.h"
#include "dsp/effects/IRCabEffect.h"
#include "dsp/effects/IRReverbEffect.h"
#include "dsp/effects/MixerEffect.h"
#include "dsp/effects/SplitterEffect.h"
#include "dsp/effects/InputAnalyzerEffect.h"
#include "dsp/effects/SimpleCabEffect.h"
#if defined(GUITARFX_ENABLE_WASM_EFFECTS)
#endif

namespace nam
{
namespace factory
{
void ForceFactoryRegistration();
}
} // namespace nam

namespace guitarfx
{
/// RegisterAllEffects' work. Call that instead.
inline void RegisterBuiltinEffectTypes()
{
    ::nam::factory::ForceFactoryRegistration();

    // Utility effects
    RegisterGainEffect();
    RegisterInputAnalyzerEffect();
#if defined(GUITARFX_ENABLE_WASM_EFFECTS)
#endif
    RegisterSplitterEffect();
    {
        EffectTypeInfo mixerInfo;
        mixerInfo.type = EffectGuids::kMixer;
        mixerInfo.aliases = {"mixer"};
        mixerInfo.displayName = "Mixer";
        mixerInfo.category = "utility";
        mixerInfo.description = "Mix parallel branches with per-input level, pan, and delay";
        mixerInfo.requiresResource = false;
        mixerInfo.parameters = {
            {"masterLevel", "Master", 0.0, -60.0, 12.0, "dB"}
            // Per-input params (level_N, pan_N, delay_N, mute_N) are dynamic
        };
        EffectRegistry::Instance().Register(mixerInfo.type, mixerInfo,
                                            []() { return std::make_unique<MixerEffect>(); });
    }

    // Dynamics
    RegisterNoiseGateEffect();
    RegisterNoiseReductionEffect();
    RegisterMultibandGateEffect();
    RegisterCompressorEffects(); // VCA and Opto compressors
    RegisterMultibandCompressorEffect();
    RegisterLimiterEffect();
    RegisterOverdriveEffect();
    RegisterDistortionEffect();
    RegisterMultibandDistortionEffect();
    RegisterFuzzEffect();

    // EQ
    RegisterParametricEQEffect();
    RegisterGraphicEQEffect();
    RegisterPickupMatchEffect();
    RegisterPitchTrackingEqEffect();

    // Amp models
    RegisterBuiltinAmpEffect();
    RegisterOptimizedNAMAmpEffect();  // NAM core-backed amp model
    RegisterOptimizedNAMFXEffect();   // NAM core-backed FX variant
    RegisterMultiModelNAMAmpEffect(); // Multi-model blend

    // Cabinet simulation
    RegisterIRCabEffect();
    RegisterSimpleCabEffect();

    // Time-based effects
    RegisterDelayEffect();
    RegisterTapeDelayEffect();
    RegisterAnalogDelayEffect();
    RegisterDoublerEffect();
    RegisterReverbEffect();
    RegisterSpringReverbEffect();
    RegisterIRReverbEffect();
    RegisterAmbientReverbEffect();
    RegisterPlateReverbEffect();
    RegisterHallReverbEffect();
    RegisterLoFiReverbEffect();
    RegisterReverseReverbEffect();
    RegisterVerbalEffect();

    // Modulation effects
    RegisterPitchShiftEffect();
    RegisterTransposeEffect();
    RegisterStftTransposeEffect();
    RegisterHybridTransposeEffect();
    RegisterChorusEffect();
    RegisterFlangerEffect();
    RegisterPhaserEffect();
    RegisterTremoloEffect();
    RegisterRotaryEffect();
    RegisterVibeEffect();
    RegisterRingModEffect();
    RegisterDispersalEffect();
    RegisterWahEffect();
    RegisterSpatial3DEffect();
    RegisterOctaveEffect();
    RegisterHarmonizerEffect();
    RegisterAutoArpEffect();

    // Synth effects
    RegisterSynthSawEffect();
    RegisterGuitarToMidiEffect();

    // after loading definitions from disk. They are not part of static registration.
}

/**
 * Registers all built-in effects with the EffectRegistry.
 * Call this at application startup before loading any presets. Every PluginController does. Only
 * the first call in the process registers anything; one made meanwhile on another thread waits for
 * it, so the built-ins are all there when this returns. A later instance therefore leaves the
 * registry's generation alone, and with it what the open instances have looked up.
 */
inline void RegisterAllEffects()
{
    static std::once_flag registered;
    std::call_once(registered, RegisterBuiltinEffectTypes);
}
} // namespace guitarfx
