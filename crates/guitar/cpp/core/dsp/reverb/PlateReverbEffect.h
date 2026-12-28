#pragma once

/**
 * PlateReverbEffect.h — dedicated studio plate reverb (`reverb_plate`).
 *
 * Models the dense, instantaneous onset and bright metallic sheen of a studio plate:
 *   - 6-stage stereo input allpass diffuser (no discrete room-echo gap)
 *   - Bending-wave dispersion stage (high frequencies lead lows, inverse of a spring)
 *   - 16-line coprime Hadamard FDN (`FdnTank`) tuned to plate dimensions with calibrated RT60
 *   - Damper pad control coupling both the loop's high-band decay and output roll-off
 *   - Optional tube/transformer preamp drive into the plate driver coil
 *
 * Lightweight (~0.3 MB at 48 kHz) compared to Verbal's dual-engine workstation.
 */

#include "dsp/BiquadDesign.h"
#include "dsp/EffectGuids.h"
#include "dsp/EffectParamSpec.h"
#include "dsp/EffectProcessor.h"
#include "dsp/EffectRegistry.h"
#include "dsp/effects/DelayLineSupport.h"
#include "dsp/effects/ReverbPresets.h"
#include "dsp/reverb/FdnTank.h"
#include "dsp/reverb/ReverbBlocks.h"
#include "dsp/reverb/VerbalStages.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <memory>
#include <numeric>
#include <string>
#include <string_view>
#include <vector>

namespace guitarfx::plate_reverb
{
inline constexpr const char* kModelLabels[] = {"Steel 140", "Gold Foil", "Vintage Tube", "Bright Modern"};

enum Param : std::size_t
{
    kModel,
    kDecay,
    kPreDelay,
    kDamping,
    kLowCut,
    kMod,
    kDrive,
    kMix,
    kWidth,
    kOutputGain,
    kParamCount
};

inline constexpr std::array<EffectParamSpec, kParamCount> kParams = {{
    {"model", "Plate", 0.0, 0.0, 3.0, "enum", "Plate", false, 1.0, kModelLabels},
    LogTaper({"decay", "Decay", 2.4, 0.2, 12.0, "s", "Plate"}),
    {"preDelay", "Pre-Delay", 8.0, 0.0, 200.0, "ms", "Plate"},
    {"damping", "Damping", 0.38, 0.0, 1.0, "amount", "Plate"},
    LogTaper({"lowCut", "Low Cut", 140.0, 20.0, 1000.0, "Hz", "Tone"}),
    {"mod", "Mod", 0.28, 0.0, 1.0, "amount", "Tone"},
    {"drive", "Drive", 0.0, 0.0, 1.0, "amount", "Tone"},
    {"mix", "Mix", 0.28, 0.0, 1.0, "amount", "Plate"},
    {"width", "Width", 1.0, 0.0, 1.25, "amount", "Advanced", true},
    {"outputGain", "Output", 0.0, -18.0, 12.0, "dB", "Advanced", true},
}};

struct Voicing
{
    double lineMinMs;
    double lineMaxMs;
    double diffMinMs;
    double diffMaxMs;
    float diffGain;
    float dispCoeff; ///< Negative first-order allpass pole: highs lead lows (plate dispersion)
    double modMs;
    double modHz;
    double highCrossoverHz;
    double highRatioMin;
    double lowRatio;
    double lpMinHz;
    double lpMaxHz;
    double presenceHz;
    double presenceDb;
    float makeupDb;
    float baseDrive;
};

inline constexpr std::array<Voicing, 4> kVoicings = {{
    // Steel 140: classic EMT 140 steel plate — tight, silky, present midrange sheen.
    {7.5, 29.0, 0.8, 6.4, 0.70f, -0.48f, 0.22, 0.85, 5500.0, 0.16, 0.82, 3200.0, 17500.0, 2600.0, 1.5, -2.6f, 0.0f},
    // Gold Foil: EMT 240 — smaller, ultra-dense, velvety dark top end.
    {5.0, 19.0, 0.6, 4.8, 0.73f, -0.38f, 0.18, 1.05, 4200.0, 0.14, 0.76, 2600.0, 13500.0, 1800.0, 1.0, -2.9f, 0.0f},
    // Vintage Tube: EMT 140 driven through tube amp + transformer warmth.
    {8.5, 33.0, 0.9, 7.0, 0.69f, -0.45f, 0.26, 0.72, 4800.0, 0.15, 0.92, 2900.0, 15000.0, 1100.0, 1.8, -2.4f, 0.22f},
    // Bright Modern: airy studio digital plate with extended sheen and wide stereo bloom.
    {10.0, 38.0, 1.0, 7.6, 0.72f, -0.52f, 0.34, 0.95, 7200.0, 0.22, 0.85, 4200.0, 20000.0, 4200.0, 1.4, -2.2f, 0.0f},
}};

/// Four cascaded 1-sample first-order allpasses with negative coefficient: high frequencies
/// experience less phase delay than lows, giving the crisp, liquid transient sheen of a plate.
class PlateDispersion
{
  public:
    static constexpr std::size_t kStages = 4;

    void Reset() noexcept
    {
        for (auto& side : mState)
        {
            side.fill(0.0f);
        }
    }

    void Process(float& l, float& r, float coeff) noexcept
    {
        l = ProcessSide(0, l, coeff);
        r = ProcessSide(1, r, coeff);
    }

  private:
    [[nodiscard]] float ProcessSide(std::size_t side, float x, float a) noexcept
    {
        for (std::size_t i = 0; i < kStages; ++i)
        {
            const float delayed = mState[side][i];
            const float w = x - a * delayed;
            mState[side][i] = delay_line::FlushDenormal(w);
            x = a * w + delayed;
        }

        return x;
    }

    std::array<std::array<float, kStages>, 2> mState{};
};

[[nodiscard]] inline std::vector<EffectPresetDefinition> FactoryPresets(const std::vector<ParameterDef>& p)
{
    using reverb_presets::MakePreset;
    return {
        MakePreset(p, "studio-plate", "Studio Plate", true, {}),
        MakePreset(
            p, "gold-foil", "Gold Foil", false,
            {{"model", 1}, {"decay", 1.8}, {"preDelay", 4.0}, {"damping", 0.45}, {"lowCut", 180.0}, {"mix", 0.26}}),
        MakePreset(p, "vintage-tube", "Vintage Tube", false,
                   {{"model", 2},
                    {"decay", 2.8},
                    {"preDelay", 12.0},
                    {"damping", 0.42},
                    {"lowCut", 120.0},
                    {"drive", 0.35},
                    {"mix", 0.3}}),
        MakePreset(p, "bright-modern", "Bright Modern", false,
                   {{"model", 3},
                    {"decay", 3.2},
                    {"preDelay", 18.0},
                    {"damping", 0.2},
                    {"lowCut", 160.0},
                    {"mod", 0.4},
                    {"width", 1.15},
                    {"mix", 0.28}}),
        MakePreset(
            p, "short-plate", "Short Plate", false,
            {{"model", 1}, {"decay", 0.75}, {"preDelay", 2.0}, {"damping", 0.35}, {"lowCut", 200.0}, {"mix", 0.24}}),
        MakePreset(p, "lead-plate", "Lead Plate", false,
                   {{"model", 0},
                    {"decay", 3.4},
                    {"preDelay", 35.0},
                    {"damping", 0.32},
                    {"lowCut", 220.0},
                    {"mod", 0.35},
                    {"drive", 0.18},
                    {"mix", 0.32}}),
        MakePreset(p, "huge-plate", "Huge Plate", false,
                   {{"model", 3},
                    {"decay", 7.5},
                    {"preDelay", 25.0},
                    {"damping", 0.28},
                    {"lowCut", 140.0},
                    {"mod", 0.55},
                    {"width", 1.2},
                    {"mix", 0.34}}),
    };
}
} // namespace guitarfx::plate_reverb

namespace guitarfx
{
class PlateReverbEffect : public EffectProcessor
{
  public:
    PlateReverbEffect()
    {
        for (std::size_t i = 0; i < plate_reverb::kParamCount; ++i)
        {
            mValues[i] = plate_reverb::kParams[i].defaultValue;
        }
    }

    void Prepare(double sampleRate, int maxBlockSize) override
    {
        if (!ValidatePrepare(sampleRate, maxBlockSize))
        {
            return;
        }

        mSampleRate = sampleRate;
        mMaxBlockSize = maxBlockSize;

        const auto preSamples = static_cast<std::size_t>((kMaxPreDelayMs + 8.0) * 0.001 * sampleRate) + 16;
        mPreL.Resize(preSamples);
        mPreR.Resize(preSamples);
        mPreDelay.Prepare(sampleRate);
        mPreDelay.SetTimeConstantMs(40.0);
        mPreDelay.SetMaxStep(delay_line::kMaxGlideStep);

        mDiffuser.Prepare(sampleRate, 12.0);
        mTank.Prepare(sampleRate, 46.0);
        mDispersion.Reset();

        mMix.SetTime(0.015, sampleRate);
        mWidth.SetTime(0.015, sampleRate);
        mOutputGain.SetTime(0.015, sampleRate);
        mDrive.SetTime(0.02, sampleRate);
        mMakeup.SetTime(0.03, sampleRate);
        mDispCoeff.SetTime(0.03, sampleRate);
        mFilterRampSamples = std::max(1, static_cast<int>(0.03 * sampleRate));

        mPrepared = true;
        mHasProcessed = false;
        mHeld = false;
        ApplySettings(true);
        Reset();
    }

    void Reset() override
    {
        mPreL.Clear();
        mPreR.Clear();
        mDiffuser.Reset();
        mTank.Reset();
        mDispersion.Reset();

        for (auto& side : mFilterState)
        {
            side = {};
        }

        mFilterRamp = 0;
        mHighPass.Finish();
        mPresence.Finish();
        mLowPass.Finish();
        mPreDelay.Snap(mPreDelay.Target());
        SnapSmoothers();
    }

    void Process(float** inputs, float** outputs, int numSamples) override
    {
        if (!outputs || numSamples <= 0)
        {
            return;
        }

        if (!mEnabled || !mPrepared)
        {
            if (mPrepared)
            {
                mHeld = true;
            }

            CopyStereoInputToOutput(inputs, outputs, numSamples);
            return;
        }

        if (mHeld)
        {
            Reset();
            ApplySettings(true);
            mDirty = false;
            mHeld = false;
            mHasProcessed = true;
        }
        else if (!mHasProcessed)
        {
            ApplySettings(true);
            mDirty = false;
            mHasProcessed = true;
        }
        else if (mDirty)
        {
            mDirty = false;
            ApplySettings(false);
        }

        float lastOut = 0.0f;

        for (int i = 0; i < numSamples; ++i)
        {
            const float inL = reverb::ScrubNonFinite(inputs && inputs[0] ? inputs[0][i] : 0.0f);
            const float inR = reverb::ScrubNonFinite(inputs && inputs[1] ? inputs[1][i] : inL);

            const float mix = mMix.Next();
            const float width = mWidth.Next();
            const float outGain = mOutputGain.Next();
            const float drive = mDrive.Next();
            const float makeup = mMakeup.Next();
            const float dispCoeff = mDispCoeff.Next();

            const double pre = mPreDelay.Next();
            float feedL = mPreL.ReadHermite(pre);
            float feedR = mPreR.ReadHermite(pre);
            mPreL.Write(inL);
            mPreR.Write(inR);

            // Optional tube/transformer preamp drive into the plate driver coil.
            if (drive > 1.0e-4f)
            {
                const float g = 1.0f + drive * 3.5f;
                const float satL = delay_line::AsymSaturate(feedL * g, 0.9f, 0.14f) / (1.0f + drive * 1.4f);
                const float satR = delay_line::AsymSaturate(feedR * g, 0.9f, 0.14f) / (1.0f + drive * 1.4f);
                const float blend = std::min(1.0f, drive * 5.0f);
                feedL += blend * (satL - feedL);
                feedR += blend * (satR - feedR);
            }

            mDispersion.Process(feedL, feedR, dispCoeff);
            mDiffuser.Process(feedL, feedR);

            float wetL = 0.0f;
            float wetR = 0.0f;
            mTank.Process(feedL, feedR, wetL, wetR);

            if (mFilterRamp > 0)
            {
                StepFilterRamp();
            }

            wetL = Filter(0, wetL) * makeup;
            wetR = Filter(1, wetR) * makeup;

            const float mid = 0.5f * (wetL + wetR);
            const float side = 0.5f * (wetL - wetR) * width;
            wetL = (mid + side) * outGain;
            wetR = (mid - side) * outGain;
            lastOut = std::fabs(wetL) + std::fabs(wetR);

            const float dry = 1.0f - mix;

            if (outputs[0])
            {
                outputs[0][i] = inL * dry + wetL * mix;
            }

            if (outputs[1])
            {
                outputs[1][i] = inR * dry + wetR * mix;
            }
        }

        if (!mTank.StateFinite() || !IsFinite(lastOut))
        {
            Reset();
        }
    }

    void SetParam(const std::string& key, double value) override
    {
        const std::size_t index = FindParamSpec(plate_reverb::kParams, key);

        if (index == plate_reverb::kParamCount || !IsFinite(value))
        {
            return;
        }

        const double normalised = NormaliseParamValue(plate_reverb::kParams[index], value);

        if (normalised == mValues[index])
        {
            return;
        }

        mValues[index] = normalised;

        if (mPrepared && mHasProcessed && !mDirty)
        {
            if (index == plate_reverb::kMix)
            {
                mMix.SetTarget(static_cast<float>(normalised));
                return;
            }

            if (index == plate_reverb::kWidth)
            {
                mWidth.SetTarget(static_cast<float>(normalised));
                return;
            }

            if (index == plate_reverb::kOutputGain)
            {
                mOutputGain.SetTarget(static_cast<float>(std::pow(10.0, normalised / 20.0)));
                return;
            }
        }

        mDirty = true;
    }

    void SetConfig(const std::string&, const std::string&) override
    {
    }

    [[nodiscard]] double GetParam(const std::string& key) const override
    {
        const std::size_t index = FindParamSpec(plate_reverb::kParams, key);
        return index == plate_reverb::kParamCount ? 0.0 : mValues[index];
    }

    [[nodiscard]] std::string GetType() const override
    {
        return "reverb_plate";
    }

    [[nodiscard]] std::string GetCategory() const override
    {
        return "reverb";
    }

  private:
    static constexpr double kMaxPreDelayMs = 200.0;
    static constexpr double kDecayScale = 1.08;

    [[nodiscard]] static bool Coprime(long long n, const std::array<double, reverb::FdnTank::kLines>& set,
                                      std::size_t count) noexcept
    {
        for (std::size_t j = 0; j < count; ++j)
        {
            if (std::gcd(n, static_cast<long long>(set[j])) != 1)
            {
                return false;
            }
        }

        return true;
    }

    void ApplySettings(bool snap) noexcept
    {
        if (!mPrepared)
        {
            return;
        }

        const auto modelIdx =
            static_cast<std::size_t>(std::clamp(static_cast<int>(std::lround(mValues[plate_reverb::kModel])), 0, 3));
        const plate_reverb::Voicing& v = plate_reverb::kVoicings[modelIdx];
        const double fs = mSampleRate;

        const double decay = mValues[plate_reverb::kDecay];
        const double preMs = mValues[plate_reverb::kPreDelay];
        const double damping = mValues[plate_reverb::kDamping];
        const double lowCutHz = mValues[plate_reverb::kLowCut];
        const double mod = mValues[plate_reverb::kMod];
        const double drive = std::clamp(v.baseDrive + mValues[plate_reverb::kDrive] * (1.0 - v.baseDrive), 0.0, 1.0);

        // Spread 16 coprime delay lines geometrically over the plate's dimensions.
        std::array<double, reverb::FdnTank::kLines> lengths{};
        const double ratio = std::pow(v.lineMaxMs / v.lineMinMs, 1.0 / 15.0);
        double ms = v.lineMinMs;

        for (std::size_t i = 0; i < lengths.size(); ++i)
        {
            auto samples = static_cast<long long>(std::lround(ms * 0.001 * fs * (1.0 + 0.025 * std::sin(2.1 * i))));

            while (!Coprime(samples, lengths, i))
            {
                ++samples;
            }

            lengths[i] = static_cast<double>(samples);
            ms *= ratio;
        }

        std::array<double, reverb::FdnTank::kLines> order{};

        for (std::size_t i = 0; i < order.size(); ++i)
        {
            order[i] = lengths[(i * 7) % order.size()];
        }

        mTank.SetLengths(order, snap);
        const double brightness = 1.0 - damping;
        const double highRatio = v.highRatioMin * std::pow(0.98 / v.highRatioMin, brightness);
        mTank.SetCrossovers(200.0, v.highCrossoverHz);
        mTank.SetDecay(decay * kDecayScale, v.lowRatio, highRatio);
        mTank.SetModulation((v.modMs + 0.85 * mod * mod) * 0.001 * fs, v.modHz * (0.6 + 0.8 * mod));
        mTank.SetCeiling(2.4f);

        mDiffuser.Configure(6, v.diffMinMs, v.diffMaxMs);
        mDiffuser.SetGain(v.diffGain);
        mDiffuser.SetModulation(0.18 * mod * 0.001 * fs, 0.53);

        mPreDelay.SetTarget(preMs * 0.001 * fs + delay_line::kMinHermiteDelay);
        mMix.SetTarget(static_cast<float>(mValues[plate_reverb::kMix]));
        mWidth.SetTarget(static_cast<float>(mValues[plate_reverb::kWidth]));
        mOutputGain.SetTarget(static_cast<float>(std::pow(10.0, mValues[plate_reverb::kOutputGain] / 20.0)));
        mDrive.SetTarget(static_cast<float>(drive));
        mMakeup.SetTarget(static_cast<float>(std::pow(10.0, v.makeupDb / 20.0)));
        mDispCoeff.SetTarget(v.dispCoeff);

        const double lpHz = v.lpMinHz * std::pow(v.lpMaxHz / v.lpMinHz, brightness);
        mHighPass.target = biquad::HighPass(lowCutHz, biquad::kButterworthQ, fs);
        mPresence.target = biquad::Peaking(v.presenceHz, 0.85, v.presenceDb, fs);
        mLowPass.target = biquad::LowPass(lpHz, 0.65, fs);

        if (snap)
        {
            mPreDelay.Snap(mPreDelay.Target());
            mTank.SnapControls();
            mDiffuser.SnapControls();
            mHighPass.Finish();
            mPresence.Finish();
            mLowPass.Finish();
            mFilterRamp = 0;
            SnapSmoothers();
        }
        else
        {
            mHighPass.Begin(mFilterRampSamples);
            mPresence.Begin(mFilterRampSamples);
            mLowPass.Begin(mFilterRampSamples);
            mFilterRamp = mFilterRampSamples;
        }
    }

    void SnapSmoothers() noexcept
    {
        mMix.Snap(mMix.Target());
        mWidth.Snap(mWidth.Target());
        mOutputGain.Snap(mOutputGain.Target());
        mDrive.Snap(mDrive.Target());
        mMakeup.Snap(mMakeup.Target());
        mDispCoeff.Snap(mDispCoeff.Target());
    }

    void StepFilterRamp() noexcept
    {
        if (--mFilterRamp == 0)
        {
            mHighPass.Finish();
            mPresence.Finish();
            mLowPass.Finish();
            return;
        }

        mHighPass.Advance();
        mPresence.Advance();
        mLowPass.Advance();
    }

    [[nodiscard]] float Filter(std::size_t side, float x) noexcept
    {
        auto& st = mFilterState[side];
        double y = st[0].Process(mHighPass.current, static_cast<double>(x));
        y = st[1].Process(mPresence.current, y);
        y = st[2].Process(mLowPass.current, y);
        return static_cast<float>(y);
    }

    std::array<double, plate_reverb::kParamCount> mValues{};
    delay_line::FractionalDelayLine mPreL;
    delay_line::FractionalDelayLine mPreR;
    delay_line::GlideRamp mPreDelay;
    plate_reverb::PlateDispersion mDispersion;
    reverb::DiffuserChain mDiffuser;
    reverb::FdnTank mTank;

    biquad::Ramp mHighPass;
    biquad::Ramp mPresence;
    biquad::Ramp mLowPass;
    int mFilterRamp = 0;
    int mFilterRampSamples = 1;
    std::array<std::array<biquad::State, 3>, 2> mFilterState{};

    reverb::Smoothed mMix, mWidth, mOutputGain, mDrive, mMakeup, mDispCoeff;
    bool mPrepared = false;
    bool mHasProcessed = false;
    bool mDirty = true;
    bool mHeld = false;
};

inline void RegisterPlateReverbEffect()
{
    EffectTypeInfo info;
    info.type = EffectGuids::kReverbPlate;
    info.aliases = {"reverb_plate"};
    info.displayName = "Plate Reverb";
    info.category = "reverb";
    info.description = "Dense studio plate reverb with bending-wave dispersion, damper control and preamp drive";
    info.requiresResource = false;
    info.parameters = BuildParameterDefs(plate_reverb::kParams);
    info.presets = plate_reverb::FactoryPresets(info.parameters);

    EffectRegistry::Instance().Register(info.type, info, []() { return std::make_unique<PlateReverbEffect>(); });
}
} // namespace guitarfx
