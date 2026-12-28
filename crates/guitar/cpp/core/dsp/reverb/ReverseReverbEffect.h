#pragma once

/**
 * ReverseReverbEffect.h — dedicated Reverse & Gated (Nonlinear) reverb (`reverb_reverse`).
 *
 * Built for pre-fuzz shoegaze swells, true time-reversed reverb tails, and 80s dynamic gated
 * reverbs — lightweight enough to run pre-drive AND post-amp, with features Verbal's Nonlinear
 * lacks:
 *   - Tempo Sync (`syncMode` + `syncDivision` + host `bpm`) locking reverse/gate timing to beats
 *   - True Reverse mode: dense diffused reverb continuously played backwards by two sin²-windowed
 *     half-cycle-offset reverse heads spanning the target window
 *   - Reverse Swell mode: 48-tap rising-envelope stereo cloud (`ShapeGenerator`) through a
 *     4-stage modulated diffuser (SPX90 / Midiverb / shoegaze pre-fuzz staple)
 *   - Gated mode: true dynamic envelope-triggered gate (Threshold, Hold = Time, Release) closing
 *     over a dense 16-line Hadamard FDN burst (AMS RMX16 / 80s studio style)
 *   - Bloom Gate mode: rising reverse swell into the FDN tank, dynamically gated on Threshold
 */

#include "dsp/BiquadDesign.h"
#include "dsp/EffectGuids.h"
#include "dsp/EffectParamSpec.h"
#include "dsp/EffectProcessor.h"
#include "dsp/EffectRegistry.h"
#include "dsp/effects/DelayLineSupport.h"
#include "dsp/effects/ReverbPresets.h"
#include "dsp/effects/TempoSync.h"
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

namespace guitarfx::reverse_reverb
{
inline constexpr const char* kModeLabels[] = {"Reverse Swell", "True Reverse", "Gated", "Bloom Gate"};
inline constexpr int kGateModes[] = {2, 3};
inline constexpr int kTempoSyncOnly[] = {1};

enum Param : std::size_t
{
    kMode,
    kTime,
    kSyncMode,
    kSyncDivision,
    kDiffusion,
    kFeedback,
    kThreshold,
    kRelease,
    kTone,
    kMod,
    kMix,
    kWidth,
    kOutputGain,
    kParamCount
};

[[nodiscard]] consteval EffectParamSpec VisibleWhen(EffectParamSpec spec, const char* key, std::span<const int> values)
{
    spec.visibleKey = key;
    spec.visibleFor = values;
    return spec;
}

inline constexpr std::array<EffectParamSpec, kParamCount> kParams = {{
    {"mode", "Mode", 0.0, 0.0, 3.0, "enum", "Reverse", false, 1.0, kModeLabels},
    LogTaper({"time", "Time", 420.0, 50.0, 2000.0, "ms", "Timing"}),
    {"syncMode", "Sync", 0.0, 0.0, 1.0, "enum", "Timing", false, 1.0, tempo_sync::kSyncModeLabelNames},
    VisibleWhen(
        {"syncDivision", "Division", 4.0, 0.0, 14.0, "enum", "Timing", false, 1.0, tempo_sync::kDivisionLabelNames},
        "syncMode", kTempoSyncOnly),
    {"diffusion", "Diffusion", 0.72, 0.0, 1.0, "amount", "Reverse"},
    {"feedback", "Feedback", 0.15, 0.0, 1.0, "amount", "Reverse"},
    VisibleWhen({"threshold", "Threshold", -34.0, -60.0, -6.0, "dB", "Gate"}, "mode", kGateModes),
    VisibleWhen(LogTaper({"release", "Release", 45.0, 5.0, 500.0, "ms", "Gate"}), "mode", kGateModes),
    {"tone", "Tone", 0.58, 0.0, 1.0, "amount", "Tone"},
    {"mod", "Mod", 0.25, 0.0, 1.0, "amount", "Tone"},
    {"mix", "Mix", 0.55, 0.0, 1.0, "amount", "Reverse"},
    {"width", "Width", 1.0, 0.0, 1.25, "amount", "Advanced", true},
    {"outputGain", "Output", 0.0, -18.0, 12.0, "dB", "Advanced", true},
}};

/**
 * Dual-head sin²-windowed stereo reverse reader: continuously reads a circular delay line
 * backwards at 1× speed across `windowSamples` with two heads offset by half a cycle, so
 * sin²(π·p) + sin²(π·(p+0.5)) == 1 everywhere with zero clicks.
 */
class StereoReverseReader
{
  public:
    void Prepare(double sampleRate, double maxWindowMs)
    {
        // A reverse head moves away from the write pointer at 2 samples per input sample,
        // so the line must hold at least 2 × maxWindowMs.
        const auto capacity = static_cast<std::size_t>(std::ceil(maxWindowMs * 2.05 * 0.001 * sampleRate)) + 16;
        mLineL.Resize(capacity);
        mLineR.Resize(capacity);
        Reset();
    }

    void Reset() noexcept
    {
        mLineL.Clear();
        mLineR.Clear();
        mPhase = 0.0;
    }

    void Process(float inL, float inR, double windowSamples, float& outL, float& outR) noexcept
    {
        const double maxWin = 0.49 * mLineL.MaxDelay();
        const double win = std::clamp(windowSamples, 32.0, std::max(32.0, maxWin));

        const double pA = mPhase;
        const double pB = pA >= 0.5 ? pA - 0.5 : pA + 0.5;
        const float sinA = delay_line::FastSin01(static_cast<float>(0.5 * pA));
        const float gA = sinA * sinA;
        const float gB = 1.0f - gA;

        // Head advancing backwards: delay grows at 2 samples per input sample from 2 to 2*win.
        const double dA = delay_line::kMinHermiteDelay + 2.0 * pA * win;
        const double dB = delay_line::kMinHermiteDelay + 2.0 * pB * win;

        outL = mLineL.ReadHermite(dA) * gA + mLineL.ReadHermite(dB) * gB;
        outR = mLineR.ReadHermite(dA) * gA + mLineR.ReadHermite(dB) * gB;

        mLineL.Write(delay_line::FlushDenormal(inL));
        mLineR.Write(delay_line::FlushDenormal(inR));

        mPhase += 1.0 / win;

        if (mPhase >= 1.0)
        {
            mPhase -= std::floor(mPhase);
        }
    }

  private:
    delay_line::FractionalDelayLine mLineL;
    delay_line::FractionalDelayLine mLineR;
    double mPhase = 0.0;
};

/**
 * Dynamic reverb gate with 3 dB hysteresis, fast click-free attack, hold timer (synced or ms),
 * and smooth exponential release.
 */
class DynamicReverbGate
{
  public:
    void Prepare(double sampleRate) noexcept
    {
        mSampleRate = std::max(1.0, sampleRate);
        mEnv.Prepare(mSampleRate);
        mEnv.SetTimes(1.5, 35.0);
        mAttackCoeff = static_cast<float>(1.0 - std::exp(-1.0 / (0.002 * mSampleRate)));
        Reset();
    }

    void Reset() noexcept
    {
        mEnv.Reset();
        mGain = 0.0f;
        mHoldLeft = 0;
        mOpen = false;
    }

    void Configure(double thresholdDb, double holdMs, double releaseMs) noexcept
    {
        mOpenThresh = static_cast<float>(std::pow(10.0, thresholdDb / 20.0));
        mCloseThresh = mOpenThresh * 0.70794578f; // -3 dB hysteresis
        mHoldSamples = static_cast<int>(std::lround(std::clamp(holdMs, 10.0, 2000.0) * 0.001 * mSampleRate));
        mReleaseCoeff = static_cast<float>(1.0 - std::exp(-1.0 / (std::max(0.002, releaseMs * 0.001) * mSampleRate)));
    }

    [[nodiscard]] float Process(float detectorInput) noexcept
    {
        const float env = mEnv.Process(detectorInput);

        if (env >= mOpenThresh)
        {
            mOpen = true;
            mHoldLeft = mHoldSamples;
        }
        else if (mOpen)
        {
            if (env >= mCloseThresh)
            {
                mHoldLeft = mHoldSamples;
            }
            else if (mHoldLeft > 0)
            {
                --mHoldLeft;
            }
            else
            {
                mOpen = false;
            }
        }

        const float target = mOpen ? 1.0f : 0.0f;
        const float coeff = target > mGain ? mAttackCoeff : mReleaseCoeff;
        mGain = delay_line::FlushDenormal(mGain + (target - mGain) * coeff);
        return mGain;
    }

  private:
    delay_line::EnvelopeFollower mEnv;
    double mSampleRate = 48000.0;
    float mOpenThresh = 0.02f;
    float mCloseThresh = 0.014f;
    float mAttackCoeff = 0.01f;
    float mReleaseCoeff = 0.001f;
    float mGain = 0.0f;
    int mHoldSamples = 1;
    int mHoldLeft = 0;
    bool mOpen = false;
};

[[nodiscard]] inline std::vector<EffectPresetDefinition> FactoryPresets(const std::vector<ParameterDef>& p)
{
    using reverb_presets::MakePreset;
    return {
        MakePreset(p, "shoegaze-reverse", "Shoegaze Reverse", true, {}),
        MakePreset(
            p, "true-reverse", "True Reverse", false,
            {{"mode", 1}, {"time", 360.0}, {"diffusion", 0.78}, {"feedback", 0.12}, {"tone", 0.62}, {"mix", 0.62}}),
        MakePreset(
            p, "synced-reverse", "Synced Reverse", false,
            {{"mode", 0}, {"syncMode", 1}, {"syncDivision", 4}, {"diffusion", 0.75}, {"feedback", 0.2}, {"mix", 0.55}}),
        MakePreset(p, "80s-gated", "80s Gated", false,
                   {{"mode", 2},
                    {"time", 280.0},
                    {"diffusion", 0.8},
                    {"feedback", 0.0},
                    {"threshold", -36.0},
                    {"release", 45.0},
                    {"tone", 0.65},
                    {"mix", 0.45}}),
        MakePreset(p, "tight-riff-gate", "Tight Riff Gate", false,
                   {{"mode", 2},
                    {"time", 160.0},
                    {"diffusion", 0.72},
                    {"feedback", 0.0},
                    {"threshold", -30.0},
                    {"release", 25.0},
                    {"tone", 0.7},
                    {"mix", 0.42}}),
        MakePreset(p, "pre-fuzz-wall", "Pre-Fuzz Wall", false,
                   {{"mode", 0},
                    {"time", 340.0},
                    {"diffusion", 0.88},
                    {"feedback", 0.25},
                    {"tone", 0.52},
                    {"mod", 0.35},
                    {"mix", 0.85}}),
        MakePreset(p, "bloom-gate", "Bloom Gate", false,
                   {{"mode", 3},
                    {"time", 420.0},
                    {"diffusion", 0.75},
                    {"feedback", 0.12},
                    {"threshold", -38.0},
                    {"release", 75.0},
                    {"tone", 0.55},
                    {"mix", 0.5}}),
    };
}
} // namespace guitarfx::reverse_reverb

namespace guitarfx
{
class ReverseReverbEffect : public EffectProcessor
{
  public:
    ReverseReverbEffect()
    {
        for (std::size_t i = 0; i < reverse_reverb::kParamCount; ++i)
        {
            mValues[i] = reverse_reverb::kParams[i].defaultValue;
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

        const auto shapeSamples = static_cast<std::size_t>((kMaxTimeMs + 40.0) * 0.001 * sampleRate) + 16;
        mShapeLine.Resize(shapeSamples);
        mShape.Prepare(sampleRate);
        mReverse.Prepare(sampleRate, kMaxTimeMs);
        mDiffuser.Prepare(sampleRate, 24.0);
        mTank.Prepare(sampleRate, 68.0);
        mGate.Prepare(sampleRate);

        mTimeGlide.Prepare(sampleRate);
        mTimeGlide.SetTimeConstantMs(60.0);
        mTimeGlide.SetMaxStep(delay_line::kMaxGlideStep);

        mMix.SetTime(0.015, sampleRate);
        mWidth.SetTime(0.015, sampleRate);
        mOutputGain.SetTime(0.015, sampleRate);
        mFeedback.SetTime(0.02, sampleRate);

        for (auto& g : mModeGain)
        {
            g.SetTime(0.025, sampleRate);
        }

        mFilterRampSamples = std::max(1, static_cast<int>(0.03 * sampleRate));
        mHighCut = biquad::HighPass(65.0, biquad::kButterworthQ, sampleRate);

        // Configure the dense nonlinear tank lengths once per sample rate.
        std::array<double, reverb::FdnTank::kLines> lengths{};
        const double ratio = std::pow(56.0 / 13.0, 1.0 / 15.0);
        double ms = 13.0;

        for (std::size_t i = 0; i < lengths.size(); ++i)
        {
            auto samples =
                static_cast<long long>(std::lround(ms * 0.001 * sampleRate * (1.0 + 0.025 * std::sin(2.1 * i))));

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

        mTank.SetLengths(order, true);
        mTank.SetCrossovers(240.0, 4200.0);
        mTank.SetCeiling(2.0f);

        mPrepared = true;
        mHasProcessed = false;
        mHeld = false;
        ApplySettings(true);
        Reset();
    }

    void Reset() override
    {
        mShapeLine.Clear();
        mShape.Reset();
        mReverse.Reset();
        mDiffuser.Reset();
        mTank.Reset();
        mGate.Reset();

        for (auto& side : mFilterState)
        {
            side = {};
        }

        mReverseFbL = 0.0f;
        mReverseFbR = 0.0f;
        mTankActive = false;
        mReverseActive = false;
        mFilterRamp = 0;
        mToneLp.Finish();
        mTimeGlide.Snap(mTimeGlide.Target());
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
            const float feedback = mFeedback.Next();
            const double winSamples = mTimeGlide.Next();

            const float wSwell = mModeGain[0].Next();
            const float wRev = mModeGain[1].Next();
            const float wGate = mModeGain[2].Next();
            const float wBloom = mModeGain[3].Next();

            const float mono = 0.5f * (inL + inR);
            const float gateGain = mGate.Process(mono);

            // 1. Rising reverse-envelope tap burst (used by Reverse Swell & Bloom Gate).
            float swellL = 0.0f;
            float swellR = 0.0f;

            if (wSwell > 1.0e-4f || wBloom > 1.0e-4f)
            {
                mShape.Process(mShapeLine, swellL, swellR);
                const float repeat = mShapeLine.ReadLinear(mShape.TimeSamples());
                mShapeLine.Write(delay_line::FlushDenormal(mono + feedback * delay_line::RailClip(repeat, 0.5f, 1.0f)));
            }
            else
            {
                mShapeLine.Write(0.0f);
            }

            // 2. Dense diffuser + FDN tank (feeds True Reverse, Gated, and Bloom Gate).
            const float swellBlend = std::clamp(wSwell + wBloom, 0.0f, 1.0f);
            float diffL = swellL * swellBlend + inL * (1.0f - swellBlend);
            float diffR = swellR * swellBlend + inR * (1.0f - swellBlend);

            if (wRev > 1.0e-4f)
            {
                diffL += mReverseFbR * feedback * 0.55f * wRev;
                diffR += mReverseFbL * feedback * 0.55f * wRev;
            }

            mDiffuser.Process(diffL, diffR);

            float tankL = 0.0f;
            float tankR = 0.0f;

            if (wRev + wGate + wBloom > 1.0e-4f)
            {
                mTankActive = true;
                mTank.Process(diffL, diffR, tankL, tankR);
            }
            else if (mTankActive)
            {
                mTank.Reset();
                mTankActive = false;
            }

            // 3. True time-reversed dual-head window reader over the diffused/tank wash.
            float revL = 0.0f;
            float revR = 0.0f;

            if (wRev > 1.0e-4f)
            {
                mReverseActive = true;
                const float revInL = 0.55f * diffL + 0.65f * tankL;
                const float revInR = 0.55f * diffR + 0.65f * tankR;
                mReverse.Process(revInL, revInR, winSamples, revL, revR);
                mReverseFbL = delay_line::RailClip(revL, 0.6f, 1.0f);
                mReverseFbR = delay_line::RailClip(revR, 0.6f, 1.0f);
            }
            else
            {
                if (mReverseActive)
                {
                    mReverse.Reset();
                    mReverseActive = false;
                }

                mReverseFbL = 0.0f;
                mReverseFbR = 0.0f;
            }

            // Combine active modes smoothly (zero clicks when switching Mode).
            float wetL = wSwell * diffL * 1.15f + wRev * revL * 1.25f + wGate * tankL * gateGain * 1.35f +
                         wBloom * (0.5f * diffL + 0.7f * tankL) * gateGain * 1.25f;
            float wetR = wSwell * diffR * 1.15f + wRev * revR * 1.25f + wGate * tankR * gateGain * 1.35f +
                         wBloom * (0.5f * diffR + 0.7f * tankR) * gateGain * 1.25f;

            if (mFilterRamp > 0)
            {
                StepFilterRamp();
            }

            wetL = Filter(0, wetL);
            wetR = Filter(1, wetR);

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
        if (!IsFinite(value))
        {
            return;
        }

        if (key == "bpm")
        {
            const double bpm = tempo_sync::ClampBpm(value);

            if (bpm != mBpm)
            {
                mBpm = bpm;
                mDirty = true;
            }

            return;
        }

        const std::size_t index = FindParamSpec(reverse_reverb::kParams, key);

        if (index == reverse_reverb::kParamCount)
        {
            return;
        }

        const double normalised = NormaliseParamValue(reverse_reverb::kParams[index], value);

        if (normalised == mValues[index])
        {
            return;
        }

        mValues[index] = normalised;

        if (mPrepared && mHasProcessed && !mDirty)
        {
            if (index == reverse_reverb::kMix)
            {
                mMix.SetTarget(static_cast<float>(normalised));
                return;
            }

            if (index == reverse_reverb::kWidth)
            {
                mWidth.SetTarget(static_cast<float>(normalised));
                return;
            }

            if (index == reverse_reverb::kOutputGain)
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
        if (key == "bpm")
        {
            return mBpm;
        }

        if (key == "effectiveTimeMs")
        {
            return EffectiveTimeMs();
        }

        const std::size_t index = FindParamSpec(reverse_reverb::kParams, key);
        return index == reverse_reverb::kParamCount ? 0.0 : mValues[index];
    }

    [[nodiscard]] std::string GetType() const override
    {
        return "reverb_reverse";
    }

    [[nodiscard]] std::string GetCategory() const override
    {
        return "reverb";
    }

  private:
    static constexpr double kMinTimeMs = 50.0;
    static constexpr double kMaxTimeMs = 2000.0;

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

    [[nodiscard]] double EffectiveTimeMs() const noexcept
    {
        const bool synced = tempo_sync::ClampSyncMode(mValues[reverse_reverb::kSyncMode]) == tempo_sync::kSyncModeTempo;

        if (synced)
        {
            const int div = tempo_sync::ClampDivision(mValues[reverse_reverb::kSyncDivision]);
            return std::clamp(tempo_sync::DivisionDelayMs(mBpm, div), kMinTimeMs, kMaxTimeMs);
        }

        return std::clamp(mValues[reverse_reverb::kTime], kMinTimeMs, kMaxTimeMs);
    }

    void ApplySettings(bool snap) noexcept
    {
        if (!mPrepared)
        {
            return;
        }

        const double fs = mSampleRate;
        const int mode = std::clamp(static_cast<int>(std::lround(mValues[reverse_reverb::kMode])), 0, 3);
        const double timeMs = EffectiveTimeMs();
        const double diffusion = mValues[reverse_reverb::kDiffusion];
        const double feedback = mValues[reverse_reverb::kFeedback];
        const double thresholdDb = mValues[reverse_reverb::kThreshold];
        const double releaseMs = mValues[reverse_reverb::kRelease];
        const double tone = mValues[reverse_reverb::kTone];
        const double mod = mValues[reverse_reverb::kMod];

        for (std::size_t m = 0; m < 4; ++m)
        {
            mModeGain[m].SetTarget(static_cast<int>(m) == mode ? 1.0f : 0.0f);
        }

        mTimeGlide.SetTarget(timeMs * 0.001 * fs);
        // Shape 1 = Reverse ramp, Shape 0 = Swoosh for Bloom Gate.
        mShape.Configure(mode == 3 ? 0 : 1, timeMs, 0.35 + 0.5 * mod, mod, snap);
        mGate.Configure(thresholdDb, timeMs, releaseMs);

        mDiffuser.Configure(4, 2.0, 14.0);
        mDiffuser.SetGain(static_cast<float>(0.72 * diffusion));
        mDiffuser.SetModulation(0.45 * mod * 0.001 * fs, 0.55);

        // Dense nonlinear FDN tank: shorter in True Reverse so the reversed slices stay distinct,
        // fuller in Gated/Bloom Gate so the held burst has rich 80s studio density.
        const double tankRt60 = mode == 1 ? std::clamp(timeMs * 0.001 * 0.85, 0.25, 1.4)
                                          : std::clamp(0.9 + timeMs * 0.001 * 1.4 + feedback * 2.5, 0.6, 5.0);
        const double highRatio = 0.2 * std::pow(1.0 / 0.2, tone);
        mTank.SetDecay(tankRt60, 0.8, highRatio);
        mTank.SetModulation((0.25 + 0.9 * mod * mod) * 0.001 * fs, 0.5 + 0.7 * mod);

        mMix.SetTarget(static_cast<float>(mValues[reverse_reverb::kMix]));
        mWidth.SetTarget(static_cast<float>(mValues[reverse_reverb::kWidth]));
        mOutputGain.SetTarget(static_cast<float>(std::pow(10.0, mValues[reverse_reverb::kOutputGain] / 20.0)));
        mFeedback.SetTarget(static_cast<float>(0.68 * feedback));

        const double lpHz = 1600.0 * std::pow(16000.0 / 1600.0, tone);
        mToneLp.target = biquad::LowPass(lpHz, 0.65, fs);

        if (snap)
        {
            mTimeGlide.Snap(mTimeGlide.Target());
            mDiffuser.SnapControls();
            mTank.SnapControls();
            mToneLp.Finish();
            mFilterRamp = 0;
            SnapSmoothers();
        }
        else
        {
            mToneLp.Begin(mFilterRampSamples);
            mFilterRamp = mFilterRampSamples;
        }
    }

    void SnapSmoothers() noexcept
    {
        mMix.Snap(mMix.Target());
        mWidth.Snap(mWidth.Target());
        mOutputGain.Snap(mOutputGain.Target());
        mFeedback.Snap(mFeedback.Target());

        for (auto& g : mModeGain)
        {
            g.Snap(g.Target());
        }
    }

    void StepFilterRamp() noexcept
    {
        if (--mFilterRamp == 0)
        {
            mToneLp.Finish();
            return;
        }

        mToneLp.Advance();
    }

    [[nodiscard]] float Filter(std::size_t side, float x) noexcept
    {
        auto& st = mFilterState[side];
        double y = st[0].Process(mHighCut, static_cast<double>(x));
        y = st[1].Process(mToneLp.current, y);
        return static_cast<float>(y);
    }

    std::array<double, reverse_reverb::kParamCount> mValues{};
    double mBpm = tempo_sync::kDefaultBpm;

    delay_line::FractionalDelayLine mShapeLine;
    reverb::ShapeGenerator mShape;
    reverse_reverb::StereoReverseReader mReverse;
    reverb::DiffuserChain mDiffuser;
    reverb::FdnTank mTank;
    reverse_reverb::DynamicReverbGate mGate;
    delay_line::GlideRamp mTimeGlide;

    BiquadCoefficients mHighCut;
    biquad::Ramp mToneLp;
    int mFilterRamp = 0;
    int mFilterRampSamples = 1;
    std::array<std::array<biquad::State, 2>, 2> mFilterState{};

    float mReverseFbL = 0.0f;
    float mReverseFbR = 0.0f;
    reverb::Smoothed mMix, mWidth, mOutputGain, mFeedback;
    std::array<reverb::Smoothed, 4> mModeGain;

    bool mPrepared = false;
    bool mHasProcessed = false;
    bool mDirty = true;
    bool mHeld = false;
    bool mTankActive = false;
    bool mReverseActive = false;
};

inline void RegisterReverseReverbEffect()
{
    EffectTypeInfo info;
    info.type = EffectGuids::kReverbReverse;
    info.aliases = {"reverb_reverse"};
    info.displayName = "Reverse & Gated Reverb";
    info.category = "reverb";
    info.description = "Tempo-synced Reverse Swell, True Reverse, Dynamic Gated and Bloom Gate nonlinear reverb";
    info.requiresResource = false;
    info.requiresTempo = true;
    info.parameters = BuildParameterDefs(reverse_reverb::kParams);
    info.presets = reverse_reverb::FactoryPresets(info.parameters);

    EffectRegistry::Instance().Register(info.type, info, []() { return std::make_unique<ReverseReverbEffect>(); });
}
} // namespace guitarfx
