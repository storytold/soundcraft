#pragma once

#include "dsp/EffectGuids.h"
#include "dsp/EffectProcessor.h"
#include "dsp/EffectRegistry.h"
#include "dsp/FiniteCheck.h"
#include "dsp/effects/DelayLineSupport.h"
#include "dsp/effects/GrainPitchShifter.h"
#include "dsp/effects/ReverbPresets.h"
#include "dsp/reverb/FdnTank.h"
#include "dsp/reverb/ReverbBlocks.h"
#include "dsp/reverb/VerbalStages.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <numeric>
#include <string>
#include <vector>

namespace guitarfx
{
/**
 * Long, diffuse reverb: a 6-stage modulated stereo input diffuser feeding a 16-line coprime
 * Hadamard FDN (`FdnTank`), with soft early reflections off a glided pre-delay line.
 *
 * Shimmer feeds the late reverb back into the diffuser and tank through a pitch shifter, an octave
 * up by default, so each pass round the tank comes back higher and the tail climbs into a halo.
 * Shimmer is how much goes round. The return is band-limited and soft-limited, so even at full
 * Shimmer and Decay it dies away cleanly rather than running away.
 *
 * Freeze holds the tail: the FDN stops losing energy across all three bands and closes its intake
 * (input, early reflections and shimmer return), so what was ringing rings on smoothly under
 * whatever is played next. Turning it off lets the tail decay from there at the Decay setting.
 */
class AmbientReverbEffect : public EffectProcessor
{
  public:
    void Prepare(double sampleRate, int maxBlockSize) override
    {
        if (!ValidatePrepare(sampleRate, maxBlockSize))
        {
            return;
        }

        mSampleRate = sampleRate;
        mMaxBlockSize = maxBlockSize;

        const auto preSamples =
            static_cast<std::size_t>((kMaxPreDelayMs + kMaxEarlyTapMs + 12.0) * 0.001 * sampleRate) + 16;
        mPreL.Resize(preSamples);
        mPreR.Resize(preSamples);
        mPreDelay.Prepare(sampleRate);
        mPreDelay.SetTimeConstantMs(45.0);
        mPreDelay.SetMaxStep(delay_line::kMaxGlideStep);

        for (std::size_t tap = 0; tap < kEarlyTapCount; ++tap)
        {
            mEarlyTapSamples[tap] = kEarlyTapMs[tap] * 0.001 * sampleRate;
            mEarlyTapMirrorSamples[tap] = (kEarlyTapMs[kEarlyTapCount - 1 - tap] + 3.0) * 0.001 * sampleRate;
        }

        mDiffuser.Prepare(sampleRate, 48.0);
        mTank.Prepare(sampleRate, 175.0);
        mShimmerReturn.Prepare(sampleRate);

        mSmoothCoeff = static_cast<float>(1.0 - std::exp(-1.0 / (std::max(1.0, sampleRate) * 0.015)));
        mFreezeCoeff = static_cast<float>(1.0 - std::exp(-1.0 / (std::max(1.0, sampleRate) * kFreezeFadeS)));
        mLateGain = static_cast<float>(std::pow(10.0, kLateMakeupDb / 20.0));

        mPrepared = true;
        mHasProcessed = false;
        mTankHeld = false;
        UpdateParameters(true);
        Reset();
    }

    void Reset() override
    {
        mPreL.Clear();
        mPreR.Clear();
        mDiffuser.Reset();
        mTank.Reset();
        mShimmerReturn.Reset();

        mWetToneStateL = 0.0f;
        mWetToneStateR = 0.0f;
        mInputHpPrevL = 0.0f;
        mInputHpPrevR = 0.0f;
        mInputHpStateL = 0.0f;
        mInputHpStateR = 0.0f;
        mLastFreezeForMod = -1.0f;

        mPreDelay.Snap(mPreDelay.Target());
        SnapSmoothers();
    }

    void Process(float** inputs, float** outputs, int numSamples) override
    {
        if (!outputs || numSamples <= 0)
        {
            return;
        }

        if (!mPrepared)
        {
            CopyInputToOutput(inputs, outputs, numSamples);
            return;
        }

        if (!mEnabled)
        {
            // Clear the tank before resuming so re-enabling does not replay a stale or frozen tail.
            mTankHeld = true;
            CopyInputToOutput(inputs, outputs, numSamples);
            return;
        }

        if (mTankHeld)
        {
            Reset();
            UpdateParameters(true);
            mDirty = false;
            mTankHeld = false;
            mHasProcessed = true;
        }
        else if (!mHasProcessed)
        {
            UpdateParameters(true);
            mDirty = false;
            mHasProcessed = true;
        }
        else if (mDirty)
        {
            mDirty = false;
            UpdateParameters(false);
        }

        float lastOut = 0.0f;

        for (int sampleIndex = 0; sampleIndex < numSamples; ++sampleIndex)
        {
            // Scrubbed: one non-finite sample from upstream would otherwise ring round the tank for good.
            const float inL = reverb::ScrubNonFinite(inputs && inputs[0] ? inputs[0][sampleIndex] : 0.0f);
            const float inR = reverb::ScrubNonFinite(inputs && inputs[1] ? inputs[1][sampleIndex] : inL);

            mToneCoeff = FlushNearZero(mToneCoeff + (mToneCoeffTarget - mToneCoeff) * mSmoothCoeff);
            mMixSmoothed = FlushNearZero(mMixSmoothed + (static_cast<float>(mMix) - mMixSmoothed) * mSmoothCoeff);
            mWidthSmoothed =
                FlushNearZero(mWidthSmoothed + (static_cast<float>(mWidth) - mWidthSmoothed) * mSmoothCoeff);
            mOutputGainSmoothed =
                FlushNearZero(mOutputGainSmoothed + (mOutputGainTarget - mOutputGainSmoothed) * mSmoothCoeff);
            mFreezeSmoothed =
                FlushNearZero(mFreezeSmoothed + ((mFreeze ? 1.0f : 0.0f) - mFreezeSmoothed) * mFreezeCoeff);
            mShimmerSmoothed = FlushNearZero(mShimmerSmoothed + (mShimmerTarget - mShimmerSmoothed) * mSmoothCoeff);

            // Frozen, the tank holds its energy and takes nothing new (neither dry input nor shimmer).
            const float intake = 1.0f - mFreezeSmoothed;
            mTank.SetHold(mFreezeSmoothed);

            if (std::fabs(mFreezeSmoothed - mLastFreezeForMod) > 1.0e-4f)
            {
                mLastFreezeForMod = mFreezeSmoothed;
                mTank.SetModDepth(mModDepthSamples * (1.0 - 0.7 * mFreezeSmoothed));
            }

            const float wetMix = mMixSmoothed;
            const float dryMix = 1.0f - wetMix;

            // Highpass the reverb feed so DC and sub-bass cannot accumulate on very long decays.
            const float hpL = ProcessInputHighpass(inL, mInputHpPrevL, mInputHpStateL);
            const float hpR = ProcessInputHighpass(inR, mInputHpPrevR, mInputHpStateR);

            const float monoIn = 0.5f * (hpL + hpR);
            const float sideIn = 0.5f * (hpL - hpR);
            const float wetInL = monoIn + sideIn * 0.35f;
            const float wetInR = monoIn - sideIn * 0.35f;

            const double pre = mPreDelay.Next();
            const float preL = mPreL.ReadHermite(pre);
            const float preR = mPreR.ReadHermite(pre);

            float earlyL = preL * 0.38f;
            float earlyR = preR * 0.38f;

            for (std::size_t tap = 0; tap < kEarlyTapCount; ++tap)
            {
                earlyL += mPreL.ReadLinear(pre + mEarlyTapSamples[tap]) * kEarlyTapGains[tap];
                earlyR +=
                    mPreR.ReadLinear(pre + mEarlyTapMirrorSamples[tap]) * kEarlyTapGains[kEarlyTapCount - 1 - tap];
            }

            mPreL.Write(wetInL);
            mPreR.Write(wetInR);

            const float shimmerFeed = mShimmerSmoothed * intake;
            // Cross the shimmer return L<->R so each harmonic climb spreads across the stereo field.
            float feedL = (preL + earlyL * 0.24f) * intake + mShimmerReturn.Right() * shimmerFeed;
            float feedR = (preR + earlyR * 0.24f) * intake + mShimmerReturn.Left() * shimmerFeed;

            mDiffuser.Process(feedL, feedR);

            float lateL = 0.0f;
            float lateR = 0.0f;
            mTank.Process(feedL, feedR, lateL, lateR);

            if (shimmerFeed > 1.0e-5f)
            {
                mShimmerReturn.Process(lateL, lateR);
            }
            else if (!mShimmerReturn.Silent())
            {
                mShimmerReturn.Reset();
            }

            float wetL = earlyL * 0.22f * intake + lateL * mLateGain * 0.78f;
            float wetR = earlyR * 0.22f * intake + lateR * mLateGain * 0.78f;

            mWetToneStateL = FlushNearZero(mWetToneStateL + (wetL - mWetToneStateL) * mToneCoeff);
            mWetToneStateR = FlushNearZero(mWetToneStateR + (wetR - mWetToneStateR) * mToneCoeff);
            wetL = mWetToneStateL;
            wetR = mWetToneStateR;

            const float wetMid = 0.5f * (wetL + wetR);
            const float wetSide = 0.5f * (wetL - wetR);
            const float width = mWidthSmoothed;
            wetL = (wetMid + wetSide * width) * mOutputGainSmoothed;
            wetR = (wetMid - wetSide * width) * mOutputGainSmoothed;
            lastOut = std::fabs(wetL) + std::fabs(wetR);

            if (outputs[0])
            {
                outputs[0][sampleIndex] = inL * dryMix + wetL * wetMix;
            }

            if (outputs[1])
            {
                outputs[1][sampleIndex] = inR * dryMix + wetR * wetMix;
            }
        }

        if (!IsFinite(mShimmerReturn.Left()) || !IsFinite(mShimmerReturn.Right()) || !mTank.StateFinite() ||
            !IsFinite(lastOut))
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

        if (key == "decay")
        {
            mDecay = std::clamp(value, 0.0, 1.0);
        }
        else if (key == "space")
        {
            mSpace = std::clamp(value, 0.0, 1.0);
        }
        else if (key == "diffusion")
        {
            mDiffusionAmount = std::clamp(value, 0.0, 1.0);
        }
        else if (key == "preDelay")
        {
            mPreDelayMs = std::clamp(value, 0.0, kMaxPreDelayMs);
        }
        else if (key == "tone")
        {
            mTone = std::clamp(value, 0.0, 1.0);
        }
        else if (key == "width")
        {
            mWidth = std::clamp(value, 0.0, 1.25);
        }
        else if (key == "modRate")
        {
            mModRateHz = std::clamp(value, 0.02, 2.0);
        }
        else if (key == "modDepth")
        {
            mModDepth = std::clamp(value, 0.0, 1.0);
        }
        else if (key == "mix")
        {
            mMix = std::clamp(value, 0.0, 1.0);
        }
        else if (key == "outputGain")
        {
            mOutputGainDb = std::clamp(value, -18.0, 12.0);
        }
        else if (key == "shimmer")
        {
            mShimmer = std::clamp(value, 0.0, 1.0);
        }
        else if (key == "shimmerPitch")
        {
            mShimmerPitch = static_cast<int>(
                std::lround(std::clamp(value, 0.0, static_cast<double>(kShimmerSemitones.size() - 1))));
        }
        else if (key == "freeze")
        {
            mFreeze = value >= 0.5;
        }
        else
        {
            return;
        }

        mDirty = true;
    }

    void SetConfig(const std::string&, const std::string&) override
    {
    }

    [[nodiscard]] double GetParam(const std::string& key) const override
    {
        if (key == "decay")
        {
            return mDecay;
        }

        if (key == "space")
        {
            return mSpace;
        }

        if (key == "diffusion")
        {
            return mDiffusionAmount;
        }

        if (key == "preDelay")
        {
            return mPreDelayMs;
        }

        if (key == "tone")
        {
            return mTone;
        }

        if (key == "width")
        {
            return mWidth;
        }

        if (key == "modRate")
        {
            return mModRateHz;
        }

        if (key == "modDepth")
        {
            return mModDepth;
        }

        if (key == "mix")
        {
            return mMix;
        }

        if (key == "outputGain")
        {
            return mOutputGainDb;
        }

        if (key == "shimmer")
        {
            return mShimmer;
        }

        if (key == "shimmerPitch")
        {
            return mShimmerPitch;
        }

        if (key == "freeze")
        {
            return mFreeze ? 1.0 : 0.0;
        }

        return 0.0;
    }

    [[nodiscard]] std::string GetType() const override
    {
        return "reverb_ambient";
    }

    [[nodiscard]] std::string GetCategory() const override
    {
        return "reverb";
    }

  private:
    static constexpr std::size_t kEarlyTapCount = 5;
    static constexpr double kMaxPreDelayMs = 200.0;
    static constexpr double kMaxEarlyTapMs = 52.0;
    static constexpr std::array<double, kEarlyTapCount> kEarlyTapMs = {7.0, 13.0, 21.0, 34.0, 49.0};
    static constexpr std::array<float, kEarlyTapCount> kEarlyTapGains = {0.24f, 0.18f, 0.14f, 0.10f, 0.07f};
    static constexpr double kFeedHighpassHz = 70.0;
    static constexpr double kRt60MinS = 0.8;
    static constexpr double kRt60MaxS = 20.0;
    // Matches the original AmbientReverbEffect's wet level at default settings so existing presets
    // keep their dry/wet balance after moving from 6 uncoupled combs onto FdnTank.
    static constexpr double kLateMakeupDb = 1.8;

    /// The shimmer's intervals, in the order Shimmer Pitch lists them.
    static constexpr std::array<double, 4> kShimmerSemitones = {12.0, 7.0, 19.0, -12.0};
    /// Each interval's loop gain at full Shimmer: climbs cleanly into a halo while still dying away
    /// with every other control at maximum (Decay 1, Tone 1, Space 1, Diffusion 1).
    static constexpr std::array<double, 4> kShimmerLoopGain = {0.85, 0.65, 0.85, 0.78};
    /// How long Freeze takes to close the tank to new input, and to open it again.
    static constexpr double kFreezeFadeS = 0.06;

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

    static void CopyInputToOutput(float** inputs, float** outputs, int numSamples)
    {
        for (int channel = 0; channel < 2; ++channel)
        {
            if (!outputs[channel])
            {
                continue;
            }

            if (inputs && inputs[channel])
            {
                std::copy_n(inputs[channel], numSamples, outputs[channel]);
            }
            else
            {
                std::fill_n(outputs[channel], numSamples, 0.0f);
            }
        }
    }

    float ProcessInputHighpass(float input, float& prevIn, float& prevOut) const
    {
        const float output = mInputHpAlpha * (prevOut + input - prevIn);
        prevIn = input;
        prevOut = FlushNearZero(output);
        return output;
    }

    static float FlushNearZero(float x) noexcept
    {
        return std::fabs(x) < 1.0e-9f ? 0.0f : x;
    }

    void SnapSmoothers() noexcept
    {
        mToneCoeff = mToneCoeffTarget;
        mMixSmoothed = static_cast<float>(mMix);
        mWidthSmoothed = static_cast<float>(mWidth);
        mOutputGainSmoothed = mOutputGainTarget;
        mFreezeSmoothed = mFreeze ? 1.0f : 0.0f;
        mShimmerSmoothed = mShimmerTarget;
    }

    void UpdateParameters(bool snap) noexcept
    {
        if (!mPrepared)
        {
            return;
        }

        const double fs = mSampleRate;
        mPreDelay.SetTarget(mPreDelayMs * 0.001 * fs + delay_line::kMinHermiteDelay);

        // Spread 16 coprime delay lines across a space-scaled range; Space controls size & density
        // while Decay controls calibrated RT60 independently.
        const double minMs = 19.0 + 22.0 * mSpace;
        const double maxMs = 62.0 + 96.0 * mSpace;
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

        const double rt60S = kRt60MinS * std::pow(kRt60MaxS / kRt60MinS, std::clamp(mDecay, 0.0, 1.0));
        const double highRatio = 0.14 * std::pow(0.95 / 0.14, std::clamp(mTone, 0.0, 1.0));
        mTank.SetCrossovers(220.0, 3200.0);
        mTank.SetDecay(rt60S, 0.85, highRatio);

        mModDepthSamples = (0.08 + mModDepth * (1.2 + mSpace * 1.8)) * 0.001 * fs;
        mTank.SetModulation(mModDepthSamples * (1.0 - 0.7 * (mFreeze ? 1.0 : 0.0)), mModRateHz);
        mTank.SetCeiling(2.4f);

        // 6-stage modulated stereo input diffuser (allpass gains capped at 0.72 so no metallic ring).
        mDiffuser.Configure(6, 3.5 + 3.5 * mSpace, 14.0 + 26.0 * mSpace);
        mDiffuser.SetGain(static_cast<float>(0.25 + mDiffusionAmount * 0.47));
        mDiffuser.SetModulation((0.05 + mModDepth * 0.75) * 0.001 * fs, mModRateHz * 0.67);

        // Sample-rate-invariant one-pole wet tone filter (1.2 kHz dark to 16 kHz open).
        const double toneHz = 1200.0 * std::pow(16000.0 / 1200.0, std::clamp(mTone, 0.0, 1.0));
        mToneCoeffTarget = reverb::BandDamping::OnePoleCoeff(toneHz, fs);

        const double dt = 1.0 / std::max(1.0, fs);
        const double rc = 1.0 / (2.0 * 3.14159265358979323846 * kFeedHighpassHz);
        mInputHpAlpha = static_cast<float>(rc / (rc + dt));

        mOutputGainTarget = static_cast<float>(std::pow(10.0, mOutputGainDb / 20.0));
        mShimmerTarget = static_cast<float>(mShimmer * kShimmerLoopGain[static_cast<std::size_t>(mShimmerPitch)]);
        mShimmerReturn.SetSemitones(kShimmerSemitones[static_cast<std::size_t>(mShimmerPitch)]);

        if (snap)
        {
            mPreDelay.Snap(mPreDelay.Target());
            mTank.SnapControls();
            mDiffuser.SnapControls();
            SnapSmoothers();
        }
    }

    delay_line::FractionalDelayLine mPreL;
    delay_line::FractionalDelayLine mPreR;
    delay_line::GlideRamp mPreDelay;
    std::array<double, kEarlyTapCount> mEarlyTapSamples{};
    std::array<double, kEarlyTapCount> mEarlyTapMirrorSamples{};

    reverb::DiffuserChain mDiffuser;
    reverb::FdnTank mTank;

    double mDecay = 0.50;
    double mSpace = 0.72;
    double mDiffusionAmount = 0.4;
    double mPreDelayMs = 26.0;
    double mTone = 0.42;
    double mWidth = 1.08;
    double mModRateHz = 0.18;
    double mModDepth = 0.38;
    double mMix = 0.28;
    double mOutputGainDb = 0.0;
    double mShimmer = 0.0;
    int mShimmerPitch = 0;
    bool mFreeze = false;

    float mToneCoeff = 0.25f;
    float mToneCoeffTarget = 0.25f;
    float mMixSmoothed = 0.28f;
    float mWidthSmoothed = 1.08f;
    float mOutputGainSmoothed = 1.0f;
    float mOutputGainTarget = 1.0f;
    double mModDepthSamples = 6.0;
    float mLateGain = 1.0f;
    float mSmoothCoeff = 0.0f;
    float mWetToneStateL = 0.0f;
    float mWetToneStateR = 0.0f;

    float mInputHpAlpha = 0.995f;
    float mInputHpPrevL = 0.0f;
    float mInputHpPrevR = 0.0f;
    float mInputHpStateL = 0.0f;
    float mInputHpStateR = 0.0f;

    ShimmerReturn mShimmerReturn;
    float mShimmerTarget = 0.0f;
    float mShimmerSmoothed = 0.0f;
    float mFreezeSmoothed = 0.0f;
    float mFreezeCoeff = 1.0f;
    float mLastFreezeForMod = -1.0f;
    bool mPrepared = false;
    bool mHasProcessed = false;
    bool mDirty = true;
    bool mTankHeld = false;
};

inline void RegisterAmbientReverbEffect()
{
    EffectTypeInfo info;
    info.type = EffectGuids::kReverbAmbient;
    info.aliases = {"reverb_ambient"};
    info.displayName = "Ambient Reverb";
    info.category = "reverb";
    info.description = "Long, diffuse reverb with slow modulation and wide stereo bloom";
    info.requiresResource = false;
    info.parameters = {{"decay", "Decay", 0.50, 0.0, 1.0, "", "space"},
                       {"space", "Space", 0.72, 0.0, 1.0, "", "space"},
                       {"diffusion", "Diffusion", 0.40, 0.0, 1.0, "", "space"},
                       {"preDelay", "Pre-Delay", 26.0, 0.0, 200.0, "ms", "space"},
                       {"tone", "Tone", 0.42, 0.0, 1.0, "", "tone"},
                       {"width", "Width", 1.08, 0.0, 1.25, "", "tone"},
                       {"modRate", "Mod Rate", 0.18, 0.02, 2.0, "Hz", "modulation"},
                       {"modDepth", "Mod Depth", 0.38, 0.0, 1.0, "", "modulation"},
                       {"mix", "Mix", 0.28, 0.0, 1.0, "", "tone"},
                       {"outputGain", "Output", 0.0, -18.0, 12.0, "dB", "tone", true},
                       {"shimmer", "Shimmer", 0.0, 0.0, 1.0, "", "shimmer"},
                       {"shimmerPitch",
                        "Shimmer Pitch",
                        0.0,
                        0.0,
                        3.0,
                        "enum",
                        "shimmer",
                        false,
                        1.0,
                        {"Octave Up", "Fifth Up", "Octave + Fifth", "Octave Down"}},
                       {"freeze", "Freeze", 0.0, 0.0, 1.0, "toggle", "space", false, 1.0}};
    info.presets = reverb_presets::Ambient(info.parameters);

    EffectRegistry::Instance().Register(info.type, info, []() { return std::make_unique<AmbientReverbEffect>(); });
}
} // namespace guitarfx
