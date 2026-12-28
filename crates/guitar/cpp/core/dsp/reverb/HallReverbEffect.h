#pragma once

/**
 * HallReverbEffect.h — dedicated concert/cathedral/arena/scoring hall reverb (`reverb_hall`).
 *
 * Built on a single 16-line coprime Hadamard `FdnTank` with stage early reflections, a 4-stage
 * stereo input diffuser, calibrated RT60 Decay (independent of Size), three-band loop damping,
 * and input-driven Ducking so lead guitar notes stay articulate in front of long hall tails.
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
#include <vector>

namespace guitarfx::hall_reverb
{
inline constexpr const char* kHallLabels[] = {"Concert", "Cathedral", "Arena", "Scoring Stage"};

enum Param : std::size_t
{
    kHall,
    kDecay,
    kSize,
    kPreDelay,
    kDamping,
    kLowEnd,
    kMod,
    kDucking,
    kMix,
    kWidth,
    kOutputGain,
    kParamCount
};

inline constexpr std::array<EffectParamSpec, kParamCount> kParams = {{
    {"hall", "Hall", 0.0, 0.0, 3.0, "enum", "Hall", false, 1.0, kHallLabels},
    LogTaper({"decay", "Decay", 3.2, 0.4, 20.0, "s", "Hall"}),
    {"size", "Size", 0.5, 0.0, 1.0, "amount", "Hall"},
    {"preDelay", "Pre-Delay", 22.0, 0.0, 250.0, "ms", "Hall"},
    {"damping", "Damping", 0.42, 0.0, 1.0, "amount", "Tone"},
    {"lowEnd", "Low End", 0.5, 0.0, 1.0, "amount", "Tone"},
    {"mod", "Mod", 0.35, 0.0, 1.0, "amount", "Tone"},
    {"ducking", "Ducking", 0.0, 0.0, 1.0, "amount", "Hall"},
    {"mix", "Mix", 0.28, 0.0, 1.0, "amount", "Hall"},
    {"width", "Width", 1.0, 0.0, 1.25, "amount", "Advanced", true},
    {"outputGain", "Output", 0.0, -18.0, 12.0, "dB", "Advanced", true},
}};

struct Voicing
{
    double lineMinMs;
    double lineMaxMs;
    std::size_t erCount;
    double erEndMs;
    double erDecayDb;
    float erLevel;
    float erToTank;
    double diffMinMs;
    double diffMaxMs;
    float diffGain;
    double modMs;
    double modHz;
    double highCrossoverHz;
    double lpMinHz;
    double lpMaxHz;
    float makeupDb;
};

inline constexpr std::array<Voicing, 4> kVoicings = {{
    // Concert: warm symphony hall, balanced stage reflections, lush build.
    {22.0, 68.0, 16, 68.0, 8.0, 0.42f, 0.58f, 2.0, 9.0, 0.60f, 0.34, 0.48, 3500.0, 2000.0, 11500.0, -1.2f},
    // Cathedral: tall stone vault, slow bloom, extended deep tail.
    {31.0, 96.0, 18, 95.0, 7.0, 0.35f, 0.65f, 3.0, 13.5, 0.66f, 0.45, 0.38, 3200.0, 1700.0, 10500.0, -0.6f},
    // Arena: wide distant reflections, airy midrange, open throw.
    {28.0, 88.0, 20, 115.0, 7.0, 0.38f, 0.60f, 2.6, 12.0, 0.54f, 0.38, 0.44, 3800.0, 1900.0, 10000.0, -0.9f},
    // Scoring Stage: controlled studio hall, articulate early reflections, crisp clarity.
    {16.0, 50.0, 18, 52.0, 9.5, 0.52f, 0.52f, 1.6, 7.2, 0.58f, 0.25, 0.56, 4000.0, 2400.0, 13000.0, -1.8f},
}};

[[nodiscard]] inline std::vector<EffectPresetDefinition> FactoryPresets(const std::vector<ParameterDef>& p)
{
    using reverb_presets::MakePreset;
    return {
        MakePreset(p, "concert-hall", "Concert Hall", true, {}),
        MakePreset(p, "cathedral", "Cathedral", false,
                   {{"hall", 1},
                    {"decay", 7.5},
                    {"size", 0.78},
                    {"preDelay", 36.0},
                    {"damping", 0.46},
                    {"lowEnd", 0.62},
                    {"mod", 0.5},
                    {"width", 1.15},
                    {"mix", 0.34}}),
        MakePreset(p, "arena-lead", "Arena Lead", false,
                   {{"hall", 2},
                    {"decay", 5.2},
                    {"size", 0.68},
                    {"preDelay", 45.0},
                    {"damping", 0.38},
                    {"lowEnd", 0.4},
                    {"mod", 0.42},
                    {"ducking", 0.45},
                    {"mix", 0.36}}),
        MakePreset(p, "scoring-stage", "Scoring Stage", false,
                   {{"hall", 3},
                    {"decay", 2.1},
                    {"size", 0.45},
                    {"preDelay", 14.0},
                    {"damping", 0.35},
                    {"lowEnd", 0.48},
                    {"mod", 0.22},
                    {"mix", 0.25}}),
        MakePreset(p, "warm-ballad", "Warm Ballad", false,
                   {{"hall", 0},
                    {"decay", 4.2},
                    {"size", 0.6},
                    {"preDelay", 28.0},
                    {"damping", 0.65},
                    {"lowEnd", 0.58},
                    {"mod", 0.48},
                    {"mix", 0.32}}),
        MakePreset(p, "ducked-solo", "Ducked Solo", false,
                   {{"hall", 0},
                    {"decay", 5.8},
                    {"size", 0.72},
                    {"preDelay", 50.0},
                    {"damping", 0.4},
                    {"lowEnd", 0.35},
                    {"mod", 0.45},
                    {"ducking", 0.72},
                    {"width", 1.12},
                    {"mix", 0.4}}),
        MakePreset(p, "vast-hall", "Vast Hall", false,
                   {{"hall", 1},
                    {"decay", 12.0},
                    {"size", 0.92},
                    {"preDelay", 42.0},
                    {"damping", 0.34},
                    {"lowEnd", 0.55},
                    {"mod", 0.6},
                    {"width", 1.2},
                    {"mix", 0.35}}),
    };
}
} // namespace guitarfx::hall_reverb

namespace guitarfx
{
class HallReverbEffect : public EffectProcessor
{
  public:
    HallReverbEffect()
    {
        for (std::size_t i = 0; i < hall_reverb::kParamCount; ++i)
        {
            mValues[i] = hall_reverb::kParams[i].defaultValue;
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

        const auto preSamples = static_cast<std::size_t>((kMaxPreDelayMs + 160.0) * 0.001 * sampleRate) + 16;
        mPreL.Resize(preSamples);
        mPreR.Resize(preSamples);
        mPreDelay.Prepare(sampleRate);
        mPreDelay.SetTimeConstantMs(50.0);
        mPreDelay.SetMaxStep(delay_line::kMaxGlideStep);

        mDiffuser.Prepare(sampleRate, 20.0);
        mTank.Prepare(sampleRate, 136.0);

        mMix.SetTime(0.015, sampleRate);
        mWidth.SetTime(0.015, sampleRate);
        mOutputGain.SetTime(0.015, sampleRate);
        mDuckAmount.SetTime(0.02, sampleRate);
        mMakeup.SetTime(0.03, sampleRate);
        mErLevel.SetTime(0.03, sampleRate);
        mErToTank.SetTime(0.03, sampleRate);

        mEarlyFadeSamples = std::max(1, static_cast<int>(0.025 * sampleRate));
        mFilterRampSamples = std::max(1, static_cast<int>(0.03 * sampleRate));
        mDuckAttackCoeff = static_cast<float>(1.0 - std::exp(-1.0 / (std::max(1.0, sampleRate) * 0.006)));
        mDuckReleaseCoeff = static_cast<float>(1.0 - std::exp(-1.0 / (std::max(1.0, sampleRate) * 0.14)));
        mHighCut = biquad::HighPass(25.0, biquad::kButterworthQ, sampleRate);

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

        for (auto& side : mFilterState)
        {
            side = {};
        }

        mDuckEnv = 0.0f;
        mEarlyFadeLeft = 0;
        mEarlyQueued = false;
        mFilterRamp = 0;
        mLowShelf.Finish();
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
            const float duckAmount = mDuckAmount.Next();
            const float makeup = mMakeup.Next();
            const float erLevel = mErLevel.Next();
            const float erToTank = mErToTank.Next();

            const float inputLevel = 0.5f * (std::fabs(inL) + std::fabs(inR));
            const float duckCoeff = inputLevel > mDuckEnv ? mDuckAttackCoeff : mDuckReleaseCoeff;
            mDuckEnv = delay_line::FlushDenormal(mDuckEnv + (inputLevel - mDuckEnv) * duckCoeff);
            const float duckGain = 1.0f - duckAmount * std::clamp(mDuckEnv * 3.2f, 0.0f, 0.92f);

            const double pre = mPreDelay.Next();
            float tankL = mPreL.ReadHermite(pre);
            float tankR = mPreR.ReadHermite(pre);

            float earlyL = 0.0f;
            float earlyR = 0.0f;
            ReadEarly(pre, earlyL, earlyR);

            mPreL.Write(inL);
            mPreR.Write(inR);

            tankL += earlyL * erToTank;
            tankR += earlyR * erToTank;
            mDiffuser.Process(tankL, tankR);

            float lateL = 0.0f;
            float lateR = 0.0f;
            mTank.Process(tankL, tankR, lateL, lateR);

            float wetL = earlyL * erLevel + lateL;
            float wetR = earlyR * erLevel + lateR;

            if (mFilterRamp > 0)
            {
                StepFilterRamp();
            }

            wetL = Filter(0, wetL) * makeup;
            wetR = Filter(1, wetR) * makeup;

            const float mid = 0.5f * (wetL + wetR);
            const float side = 0.5f * (wetL - wetR) * width;
            wetL = (mid + side) * duckGain * outGain;
            wetR = (mid - side) * duckGain * outGain;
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
        const std::size_t index = FindParamSpec(hall_reverb::kParams, key);

        if (index == hall_reverb::kParamCount || !IsFinite(value))
        {
            return;
        }

        const double normalised = NormaliseParamValue(hall_reverb::kParams[index], value);

        if (normalised == mValues[index])
        {
            return;
        }

        mValues[index] = normalised;

        if (mPrepared && mHasProcessed && !mDirty)
        {
            if (index == hall_reverb::kMix)
            {
                mMix.SetTarget(static_cast<float>(normalised));
                return;
            }

            if (index == hall_reverb::kWidth)
            {
                mWidth.SetTarget(static_cast<float>(normalised));
                return;
            }

            if (index == hall_reverb::kOutputGain)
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
        const std::size_t index = FindParamSpec(hall_reverb::kParams, key);
        return index == hall_reverb::kParamCount ? 0.0 : mValues[index];
    }

    [[nodiscard]] std::string GetType() const override
    {
        return "reverb_hall";
    }

    [[nodiscard]] std::string GetCategory() const override
    {
        return "reverb";
    }

  private:
    static constexpr double kMaxPreDelayMs = 250.0;
    static constexpr double kDecayScale = 1.09;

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

        const auto hallIdx =
            static_cast<std::size_t>(std::clamp(static_cast<int>(std::lround(mValues[hall_reverb::kHall])), 0, 3));
        const hall_reverb::Voicing& v = hall_reverb::kVoicings[hallIdx];
        const double fs = mSampleRate;

        const double decay = mValues[hall_reverb::kDecay];
        const double size = mValues[hall_reverb::kSize];
        const double preMs = mValues[hall_reverb::kPreDelay];
        const double damping = mValues[hall_reverb::kDamping];
        const double lowEnd = mValues[hall_reverb::kLowEnd];
        const double mod = mValues[hall_reverb::kMod];

        const double sizeScale = 0.72 + 0.58 * size;
        const double minMs = v.lineMinMs * sizeScale;
        const double maxMs = std::min(130.0, v.lineMaxMs * sizeScale);

        std::array<double, reverb::FdnTank::kLines> lengths{};
        const double ratio = std::pow(maxMs / minMs, 1.0 / 15.0);
        double ms = minMs;

        for (std::size_t i = 0; i < lengths.size(); ++i)
        {
            auto samples = static_cast<long long>(std::lround(ms * 0.001 * fs * (1.0 + 0.03 * std::sin(2.3 * i))));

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
        const double lowRatio = 0.55 * std::pow(1.25 / 0.55, lowEnd);
        const double highRatio = 0.16 * std::pow(1.0 / 0.16, brightness);
        mTank.SetCrossovers(220.0, v.highCrossoverHz);
        mTank.SetDecay(decay * kDecayScale, lowRatio, highRatio);
        mTank.SetModulation((v.modMs + 0.95 * mod * mod) * 0.001 * fs, v.modHz * (0.6 + 0.8 * mod));
        mTank.SetCeiling(2.4f);

        mDiffuser.Configure(4, v.diffMinMs * (0.8 + 0.4 * size), v.diffMaxMs * (0.8 + 0.4 * size));
        mDiffuser.SetGain(v.diffGain);
        mDiffuser.SetModulation(0.15 * mod * 0.001 * fs, 0.37);

        reverb::BuildEarlyPattern(mEarlyBuilt, v.erCount, 1.0, std::min(145.0, v.erEndMs * (0.75 + 0.5 * size)),
                                  v.erDecayDb, 0x4a11u + static_cast<unsigned>(hallIdx) * 37u, fs);
        AdoptEarlyPattern(snap);

        mPreDelay.SetTarget(preMs * 0.001 * fs + delay_line::kMinHermiteDelay);
        mMix.SetTarget(static_cast<float>(mValues[hall_reverb::kMix]));
        mWidth.SetTarget(static_cast<float>(mValues[hall_reverb::kWidth]));
        mOutputGain.SetTarget(static_cast<float>(std::pow(10.0, mValues[hall_reverb::kOutputGain] / 20.0)));
        mDuckAmount.SetTarget(static_cast<float>(mValues[hall_reverb::kDucking]));
        mMakeup.SetTarget(static_cast<float>(std::pow(10.0, v.makeupDb / 20.0)));
        mErLevel.SetTarget(v.erLevel);
        mErToTank.SetTarget(v.erToTank);

        mLowShelf.target = biquad::LowShelf(180.0, biquad::kButterworthQ, -8.0 + 11.0 * lowEnd, fs);
        const double lpHz = v.lpMinHz * std::pow(v.lpMaxHz / v.lpMinHz, brightness);
        mLowPass.target = biquad::LowPass(lpHz, 0.6, fs);

        if (snap)
        {
            mPreDelay.Snap(mPreDelay.Target());
            mTank.SnapControls();
            mDiffuser.SnapControls();
            mLowShelf.Finish();
            mLowPass.Finish();
            mFilterRamp = 0;
            SnapSmoothers();
        }
        else
        {
            mLowShelf.Begin(mFilterRampSamples);
            mLowPass.Begin(mFilterRampSamples);
            mFilterRamp = mFilterRampSamples;
        }
    }

    void AdoptEarlyPattern(bool snap) noexcept
    {
        if (snap)
        {
            mEarly[mEarlyNow] = mEarlyBuilt;
            mEarlyFadeLeft = 0;
            mEarlyQueued = false;
        }
        else if (mEarlyFadeLeft > 0)
        {
            mEarlyQueued = !mEarlyBuilt.Same(mEarly[1 - mEarlyNow]);
        }
        else if (!mEarlyBuilt.Same(mEarly[mEarlyNow]))
        {
            mEarly[1 - mEarlyNow] = mEarlyBuilt;
            mEarlyFadeLeft = mEarlyFadeSamples;
            mEarlyQueued = false;
        }
    }

    void ReadEarly(double offset, float& l, float& r) noexcept
    {
        if (mEarlyFadeLeft == 0)
        {
            ReadTaps(mEarly[mEarlyNow], offset, 1.0f, l, r);
            return;
        }

        const float done = 1.0f - static_cast<float>(mEarlyFadeLeft) / static_cast<float>(mEarlyFadeSamples);
        const float angle = static_cast<float>(0.5 * reverb::kPi) * done;
        ReadTaps(mEarly[mEarlyNow], offset, std::cos(angle), l, r);
        ReadTaps(mEarly[1 - mEarlyNow], offset, std::sin(angle), l, r);

        if (--mEarlyFadeLeft == 0)
        {
            mEarlyNow = 1 - mEarlyNow;

            if (mEarlyQueued)
            {
                mEarly[1 - mEarlyNow] = mEarlyBuilt;
                mEarlyFadeLeft = mEarlyFadeSamples;
                mEarlyQueued = false;
            }
        }
    }

    void ReadTaps(const reverb::TapSet& taps, double offset, float scale, float& l, float& r) const noexcept
    {
        for (std::size_t i = 0; i < taps.count; ++i)
        {
            const double d = offset + static_cast<double>(taps.delay[i]);
            l += scale * taps.gainL[i] * mPreL.ReadLinear(d);
            r += scale * taps.gainR[i] * mPreR.ReadLinear(d);
        }
    }

    void SnapSmoothers() noexcept
    {
        mMix.Snap(mMix.Target());
        mWidth.Snap(mWidth.Target());
        mOutputGain.Snap(mOutputGain.Target());
        mDuckAmount.Snap(mDuckAmount.Target());
        mMakeup.Snap(mMakeup.Target());
        mErLevel.Snap(mErLevel.Target());
        mErToTank.Snap(mErToTank.Target());
    }

    void StepFilterRamp() noexcept
    {
        if (--mFilterRamp == 0)
        {
            mLowShelf.Finish();
            mLowPass.Finish();
            return;
        }

        mLowShelf.Advance();
        mLowPass.Advance();
    }

    [[nodiscard]] float Filter(std::size_t side, float x) noexcept
    {
        auto& st = mFilterState[side];
        double y = st[0].Process(mHighCut, static_cast<double>(x));
        y = st[1].Process(mLowShelf.current, y);
        y = st[2].Process(mLowPass.current, y);
        return static_cast<float>(y);
    }

    std::array<double, hall_reverb::kParamCount> mValues{};
    delay_line::FractionalDelayLine mPreL;
    delay_line::FractionalDelayLine mPreR;
    delay_line::GlideRamp mPreDelay;
    std::array<reverb::TapSet, 2> mEarly;
    reverb::TapSet mEarlyBuilt;
    std::size_t mEarlyNow = 0;
    int mEarlyFadeLeft = 0;
    int mEarlyFadeSamples = 1;
    bool mEarlyQueued = false;
    reverb::DiffuserChain mDiffuser;
    reverb::FdnTank mTank;

    BiquadCoefficients mHighCut;
    biquad::Ramp mLowShelf;
    biquad::Ramp mLowPass;
    int mFilterRamp = 0;
    int mFilterRampSamples = 1;
    std::array<std::array<biquad::State, 3>, 2> mFilterState{};

    float mDuckEnv = 0.0f;
    float mDuckAttackCoeff = 0.01f;
    float mDuckReleaseCoeff = 0.001f;

    reverb::Smoothed mMix, mWidth, mOutputGain, mDuckAmount, mMakeup, mErLevel, mErToTank;
    bool mPrepared = false;
    bool mHasProcessed = false;
    bool mDirty = true;
    bool mHeld = false;
};

inline void RegisterHallReverbEffect()
{
    EffectTypeInfo info;
    info.type = EffectGuids::kReverbHall;
    info.aliases = {"reverb_hall"};
    info.displayName = "Hall Reverb";
    info.category = "reverb";
    info.description = "Spacious concert, cathedral, arena and scoring hall reverb with calibrated decay and ducking";
    info.requiresResource = false;
    info.parameters = BuildParameterDefs(hall_reverb::kParams);
    info.presets = hall_reverb::FactoryPresets(info.parameters);

    EffectRegistry::Instance().Register(info.type, info, []() { return std::make_unique<HallReverbEffect>(); });
}
} // namespace guitarfx
