#pragma once

/**
 * LoFiReverbEffect.h — vintage digital & lo-fi reverb (`reverb_lofi`).
 *
 * Distinct DSP mechanism from Soundshed's modern full-bandwidth FDN reverbs:
 *   - Classic Dattorro (1997) / Lexicon 224 figure-8 cross-coupled modulated reverb tank with
 *     4 input diffusers and multi-tap stereo decorrelated readout
 *   - Coupled internal sample-rate clock decimation (4-36 kHz) bracketed by 2-pole Butterworth
 *     anti-alias and reconstruction filters for authentic early-digital Nyquist roll-off
 *   - Smooth 16-bit down to 7-bit DAC quantization + warm input compander saturation (silent on
 *     silence — zero idle self-noise)
 *   - Tape-style slow pitch drift / wow-and-flutter modulation (`TapeTransport` + rotating phasor)
 */

#include "dsp/BiquadDesign.h"
#include "dsp/EffectGuids.h"
#include "dsp/EffectParamSpec.h"
#include "dsp/EffectProcessor.h"
#include "dsp/EffectRegistry.h"
#include "dsp/effects/DelayLineSupport.h"
#include "dsp/effects/ReverbPresets.h"
#include "dsp/effects/TapeTransport.h"
#include "dsp/reverb/ReverbBlocks.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <memory>
#include <string>
#include <vector>

namespace guitarfx::lofi_reverb
{
inline constexpr const char* kModelLabels[] = {"224 Classic", "Midiverb", "12-Bit Pedal", "Worn Tape"};

enum Param : std::size_t
{
    kModel,
    kDecay,
    kPreDelay,
    kTone,
    kClock,
    kGrit,
    kMod,
    kMix,
    kWidth,
    kOutputGain,
    kParamCount
};

inline constexpr std::array<EffectParamSpec, kParamCount> kParams = {{
    {"model", "Era", 0.0, 0.0, 3.0, "enum", "Lo-Fi", false, 1.0, kModelLabels},
    LogTaper({"decay", "Decay", 3.0, 0.3, 15.0, "s", "Lo-Fi"}),
    {"preDelay", "Pre-Delay", 18.0, 0.0, 250.0, "ms", "Lo-Fi"},
    {"tone", "Tone", 0.5, 0.0, 1.0, "amount", "Tone"},
    LogTaper({"clock", "Clock", 20000.0, 4000.0, 36000.0, "Hz", "Character"}),
    {"grit", "Grit", 0.35, 0.0, 1.0, "amount", "Character"},
    {"mod", "Drift", 0.45, 0.0, 1.0, "amount", "Character"},
    {"mix", "Mix", 0.3, 0.0, 1.0, "amount", "Lo-Fi"},
    {"width", "Width", 1.0, 0.0, 1.25, "amount", "Advanced", true},
    {"outputGain", "Output", 0.0, -18.0, 12.0, "dB", "Advanced", true},
}};

struct Voicing
{
    double sizeScale; ///< Scales the Dattorro figure-8 delay lengths
    float inputDiff1;
    float inputDiff2;
    float decayDiff1;
    float decayDiff2;
    double modHz;
    double modMs;
    float tapeWow;
    float driveBias;
    double hpHz;
    float makeupDb;
};

inline constexpr std::array<Voicing, 4> kVoicings = {{
    // 224 Classic: Lexicon 224 — lush modulated figure-8, warm dark sustain.
    {1.05, 0.72f, 0.62f, 0.68f, 0.52f, 0.52, 0.85, 0.15f, 0.15f, 95.0, 2.2f},
    // Midiverb: Alesis Midiverb II — denser shorter tank, punchy 80s bloom.
    {0.82, 0.75f, 0.66f, 0.70f, 0.55f, 0.85, 0.55, 0.05f, 0.08f, 130.0, 2.8f},
    // 12-Bit Pedal: compact vintage digital stompbox — crisp, slightly grainy tail.
    {0.72, 0.68f, 0.58f, 0.64f, 0.48f, 0.68, 0.48, 0.10f, 0.28f, 160.0, 3.0f},
    // Worn Tape: slow pitch-drifting lo-fi wash with heavy wow/flutter and warm grit.
    {1.18, 0.70f, 0.64f, 0.66f, 0.50f, 0.34, 1.15, 0.85f, 0.42f, 110.0, 2.0f},
}};

/**
 * Jon Dattorro (1997) figure-8 stereo reverb tank, scaled cleanly to any host sample rate.
 * Two cross-coupled halves: each half runs modulated decay-diffuser AP -> delay 1 -> loop LP ->
 * decay-diffuser AP 2 -> delay 2 -> cross-feed to the other half, with 7 stereo output taps per
 * side for rich uncorrelated vintage stereo width.
 */
class DattorroTank
{
  public:
    // Classic Dattorro delay times expressed in ms (derived from 29.761 kHz reference rate).
    static constexpr std::array<double, 4> kInDiffMs = {4.77, 3.60, 12.73, 9.31};
    static constexpr std::array<double, 2> kDecayAp1Ms = {22.58, 30.51};
    static constexpr std::array<double, 2> kDelay1Ms = {149.63, 141.70};
    static constexpr std::array<double, 2> kDecayAp2Ms = {60.48, 89.24};
    static constexpr std::array<double, 2> kDelay2Ms = {125.00, 106.28};

    // Multi-tap output positions (ms) off Delay1, DecayAp2, Delay2 of both halves.
    static constexpr std::array<double, 7> kTapMsL = {8.94, 99.93, 64.28, 67.07, 66.87, 6.28, 35.82};
    static constexpr std::array<double, 7> kTapMsR = {11.86, 121.87, 41.26, 89.82, 70.93, 11.26, 4.07};

    void Prepare(double sampleRate)
    {
        mSampleRate = sampleRate;
        const auto msToMax = [sampleRate](double ms) { return (ms * 1.35 + 8.0) * 0.001 * sampleRate; };

        for (std::size_t i = 0; i < 4; ++i)
        {
            mInDiff[i].Prepare(msToMax(kInDiffMs[i]));
        }

        for (std::size_t s = 0; s < 2; ++s)
        {
            mDecayAp1[s].Prepare(msToMax(kDecayAp1Ms[s]));
            mDelay1[s].Resize(static_cast<std::size_t>(std::ceil(msToMax(kDelay1Ms[s]))) + 8);
            mDecayAp2[s].Prepare(msToMax(kDecayAp2Ms[s]));
            mDelay2[s].Resize(static_cast<std::size_t>(std::ceil(msToMax(kDelay2Ms[s]))) + 8);
        }

        mEase = static_cast<float>(1.0 - std::exp(-1.0 / (0.04 * std::max(1.0, sampleRate))));
        mLengthEase = static_cast<float>(1.0 - std::exp(-1.0 / (0.12 * std::max(1.0, sampleRate))));
        mTransport.Prepare(sampleRate);
        Reset();
    }

    void Reset() noexcept
    {
        for (auto& ap : mInDiff)
        {
            ap.Reset();
        }

        for (std::size_t s = 0; s < 2; ++s)
        {
            mDecayAp1[s].Reset();
            mDelay1[s].Clear();
            mDecayAp2[s].Reset();
            mDelay2[s].Clear();
            mDampState[s] = 0.0f;
            mDcState[s] = 0.0f;
            mTankFb[s] = 0.0f;
        }

        mLfo.Reset();
        mTransport.Reset();
        mEnergy = 0.0f;
    }

    void Configure(const Voicing& v, double rt60S, double tone, double mod, bool snap) noexcept
    {
        const double fs = mSampleRate;
        mSizeTarget = static_cast<float>(v.sizeScale);
        mInDiff1Target = v.inputDiff1;
        mInDiff2Target = v.inputDiff2;
        mDecayDiff1Target = v.decayDiff1;
        mDecayDiff2Target = v.decayDiff2;

        // One figure-8 half-loop traverses Delay1 + Delay2 + DecayAp1 + DecayAp2 (~0.365 s at scale 1)
        // and attenuates by mDecay twice (at cross-feed injection and before DecayAp2), so each
        // attenuation covers one quarter-loop.
        const double quarterLoopS = 0.5 * 0.365 * v.sizeScale;
        const double decayGain = std::clamp(reverb::Rt60LoopGain(quarterLoopS, std::max(0.2, rt60S)), 0.15, 0.985);
        mDecayTarget = static_cast<float>(decayGain);

        // One-pole damping cutoff inside each half of the tank.
        const double dampHz = 1100.0 * std::pow(13500.0 / 1100.0, std::clamp(tone, 0.0, 1.0));
        mDampCoeffTarget = reverb::BandDamping::OnePoleCoeff(dampHz, fs);
        mDcCoeff = reverb::BandDamping::OnePoleCoeff(28.0, fs);

        mModTarget = static_cast<float>((0.12 + v.modMs * mod * (0.4 + 0.6 * mod)) * 0.001 * fs);
        mLfo.SetRate(v.modHz * (0.6 + 0.8 * mod), fs);
        mWowTarget = static_cast<float>(v.tapeWow * mod);
        mFlutterTarget = static_cast<float>(v.tapeWow * 0.55f * mod);

        if (snap)
        {
            mSize = mSizeTarget;
            mInDiff1 = mInDiff1Target;
            mInDiff2 = mInDiff2Target;
            mDecayDiff1 = mDecayDiff1Target;
            mDecayDiff2 = mDecayDiff2Target;
            mDecay = mDecayTarget;
            mDampCoeff = mDampCoeffTarget;
            mModDepth = mModTarget;
            mWow = mWowTarget;
            mFlutter = mFlutterTarget;
            mTransport.SetWow(mWow);
            mTransport.SetFlutter(mFlutter);
        }
    }

    void Process(float inL, float inR, float& outL, float& outR) noexcept
    {
        mSize += (mSizeTarget - mSize) * mLengthEase;
        mInDiff1 += (mInDiff1Target - mInDiff1) * mEase;
        mInDiff2 += (mInDiff2Target - mInDiff2) * mEase;
        mDecayDiff1 += (mDecayDiff1Target - mDecayDiff1) * mEase;
        mDecayDiff2 += (mDecayDiff2Target - mDecayDiff2) * mEase;
        mDecay += (mDecayTarget - mDecay) * mEase;
        mDampCoeff += (mDampCoeffTarget - mDampCoeff) * mEase;
        mModDepth += (mModTarget - mModDepth) * mEase;
        mWow = delay_line::FlushDenormal(mWow + (mWowTarget - mWow) * mEase);
        mFlutter = delay_line::FlushDenormal(mFlutter + (mFlutterTarget - mFlutter) * mEase);
        mTransport.SetWow(mWow);
        mTransport.SetFlutter(mFlutter);

        mLfo.Advance();
        const double fsMs = 0.001 * mSampleRate * static_cast<double>(mSize);
        const double wobble = mTransport.Next();

        // Sum stereo input into the 4-stage vintage input diffuser chain.
        float diff = 0.5f * (inL + inR);
        diff = mInDiff[0].Process(diff, kInDiffMs[0] * fsMs, mInDiff1);
        diff = mInDiff[1].Process(diff, kInDiffMs[1] * fsMs, mInDiff1);
        diff = mInDiff[2].Process(diff, kInDiffMs[2] * fsMs, mInDiff2);
        diff = mInDiff[3].Process(diff, kInDiffMs[3] * fsMs, mInDiff2);
        const float sideHint = 0.25f * (inL - inR);

        // Process the two cross-coupled figure-8 halves.
        std::array<float, 2> nextFb{};

        for (std::size_t s = 0; s < 2; ++s)
        {
            const float inject = diff + (s == 0 ? sideHint : -sideHint);
            const float x = inject + mDecay * mTankFb[1 - s];
            const double modOffset = static_cast<double>(mModDepth * (s == 0 ? mLfo.Sin() : mLfo.Cos())) + wobble;

            const float ap1 = mDecayAp1[s].Process(x, std::max(4.0, kDecayAp1Ms[s] * fsMs + modOffset), -mDecayDiff1);
            const float d1 = mDelay1[s].ReadHermite(kDelay1Ms[s] * fsMs);
            mDelay1[s].Write(delay_line::FlushDenormal(ap1));

            // Loop lowpass damping + DC block.
            mDampState[s] = delay_line::FlushDenormal(mDampState[s] + mDampCoeff * (d1 - mDampState[s]));
            const float dcOut = mDampState[s] - mDcState[s];
            mDcState[s] = delay_line::FlushDenormal(mDcState[s] + mDcCoeff * dcOut);

            const float ap2 = mDecayAp2[s].Process(dcOut * mDecay, kDecayAp2Ms[s] * fsMs, mDecayDiff2);
            const float d2 = mDelay2[s].ReadHermite(kDelay2Ms[s] * fsMs);
            mDelay2[s].Write(delay_line::FlushDenormal(ap2));

            nextFb[s] = delay_line::RailClip(d2, 1.2f, 2.0f);
        }

        mTankFb = nextFb;

        // Classic Dattorro 7-tap decorrelated stereo readout across both tank halves.
        float l = 0.0f;
        l += mDelay1[1].ReadLinear(kTapMsL[0] * fsMs);
        l += mDelay1[1].ReadLinear(kTapMsL[1] * fsMs);
        l -= mDelay2[1].ReadLinear(kTapMsL[2] * fsMs);
        l += mDelay2[1].ReadLinear(kTapMsL[3] * fsMs);
        l -= mDelay1[0].ReadLinear(kTapMsL[4] * fsMs);
        l -= mDelay2[0].ReadLinear(kTapMsL[5] * fsMs);
        l -= mDelay2[0].ReadLinear(kTapMsL[6] * fsMs);

        float r = 0.0f;
        r += mDelay1[0].ReadLinear(kTapMsR[0] * fsMs);
        r += mDelay1[0].ReadLinear(kTapMsR[1] * fsMs);
        r -= mDelay2[0].ReadLinear(kTapMsR[2] * fsMs);
        r += mDelay2[0].ReadLinear(kTapMsR[3] * fsMs);
        r -= mDelay1[1].ReadLinear(kTapMsR[4] * fsMs);
        r -= mDelay2[1].ReadLinear(kTapMsR[5] * fsMs);
        r -= mDelay2[1].ReadLinear(kTapMsR[6] * fsMs);

        outL = l * 0.28f;
        outR = r * 0.28f;
        mEnergy = std::fabs(outL) + std::fabs(outR);
    }

    [[nodiscard]] bool StateFinite() const noexcept
    {
        return IsFinite(mEnergy);
    }

  private:
    double mSampleRate = 48000.0;
    std::array<reverb::FractionalAllpass, 4> mInDiff;
    std::array<reverb::FractionalAllpass, 2> mDecayAp1;
    std::array<delay_line::FractionalDelayLine, 2> mDelay1;
    std::array<reverb::FractionalAllpass, 2> mDecayAp2;
    std::array<delay_line::FractionalDelayLine, 2> mDelay2;
    std::array<float, 2> mDampState{};
    std::array<float, 2> mDcState{};
    std::array<float, 2> mTankFb{};

    reverb::RotatingPhasor mLfo;
    delay_line::TapeTransport mTransport;

    float mInDiff1 = 0.72f, mInDiff1Target = 0.72f;
    float mInDiff2 = 0.62f, mInDiff2Target = 0.62f;
    float mDecayDiff1 = 0.68f, mDecayDiff1Target = 0.68f;
    float mDecayDiff2 = 0.52f, mDecayDiff2Target = 0.52f;
    float mSize = 1.0f, mSizeTarget = 1.0f;
    float mDecay = 0.75f, mDecayTarget = 0.75f;
    float mDampCoeff = 0.3f, mDampCoeffTarget = 0.3f;
    float mDcCoeff = 0.004f;
    float mModDepth = 0.0f, mModTarget = 0.0f;
    float mWow = 0.0f, mWowTarget = 0.0f;
    float mFlutter = 0.0f, mFlutterTarget = 0.0f;
    float mEase = 0.001f, mLengthEase = 0.001f;
    float mEnergy = 0.0f;
};

[[nodiscard]] inline std::vector<EffectPresetDefinition> FactoryPresets(const std::vector<ParameterDef>& p)
{
    using reverb_presets::MakePreset;
    return {
        MakePreset(p, "224-concert", "224 Concert", true, {}),
        MakePreset(p, "midiverb-bloom", "Midiverb Bloom", false,
                   {{"model", 1},
                    {"decay", 2.4},
                    {"preDelay", 12.0},
                    {"tone", 0.62},
                    {"clock", 24000.0},
                    {"grit", 0.22},
                    {"mod", 0.38},
                    {"mix", 0.28}}),
        MakePreset(p, "12bit-stompbox", "12-Bit Stompbox", false,
                   {{"model", 2},
                    {"decay", 2.0},
                    {"preDelay", 8.0},
                    {"tone", 0.55},
                    {"clock", 16000.0},
                    {"grit", 0.5},
                    {"mod", 0.3},
                    {"mix", 0.28}}),
        MakePreset(p, "worn-cassette", "Worn Cassette", false,
                   {{"model", 3},
                    {"decay", 4.5},
                    {"preDelay", 28.0},
                    {"tone", 0.34},
                    {"clock", 11000.0},
                    {"grit", 0.6},
                    {"mod", 0.78},
                    {"mix", 0.36}}),
        MakePreset(p, "dark-80s-hall", "Dark 80s Hall", false,
                   {{"model", 0},
                    {"decay", 5.5},
                    {"preDelay", 35.0},
                    {"tone", 0.28},
                    {"clock", 18000.0},
                    {"grit", 0.3},
                    {"mod", 0.62},
                    {"width", 1.15},
                    {"mix", 0.34}}),
        MakePreset(p, "bitcrushed-wash", "Bitcrushed Wash", false,
                   {{"model", 2},
                    {"decay", 6.5},
                    {"preDelay", 22.0},
                    {"tone", 0.45},
                    {"clock", 7500.0},
                    {"grit", 0.85},
                    {"mod", 0.55},
                    {"mix", 0.35}}),
        MakePreset(p, "short-vintage", "Short Vintage", false,
                   {{"model", 1},
                    {"decay", 0.85},
                    {"preDelay", 4.0},
                    {"tone", 0.58},
                    {"clock", 22000.0},
                    {"grit", 0.28},
                    {"mod", 0.2},
                    {"mix", 0.24}}),
    };
}
} // namespace guitarfx::lofi_reverb

namespace guitarfx
{
class LoFiReverbEffect : public EffectProcessor
{
  public:
    LoFiReverbEffect()
    {
        for (std::size_t i = 0; i < lofi_reverb::kParamCount; ++i)
        {
            mValues[i] = lofi_reverb::kParams[i].defaultValue;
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
        mPreDelay.SetTimeConstantMs(45.0);
        mPreDelay.SetMaxStep(delay_line::kMaxGlideStep);

        mTank.Prepare(sampleRate);

        mMix.SetTime(0.015, sampleRate);
        mWidth.SetTime(0.015, sampleRate);
        mOutputGain.SetTime(0.015, sampleRate);
        mGrit.SetTime(0.02, sampleRate);
        mClockStep.SetTime(0.03, sampleRate);
        mMakeup.SetTime(0.03, sampleRate);
        mDriveBias.SetTime(0.03, sampleRate);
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
        mTank.Reset();

        for (auto& side : mPreFilterState)
        {
            side = {};
        }

        for (auto& side : mPostFilterState)
        {
            side = {};
        }

        mClockPhase = 0.0f;
        mHeldL = 0.0f;
        mHeldR = 0.0f;
        mFilterRamp = 0;
        mInputHp.Finish();
        mAntiAlias.Finish();
        mReconLp.Finish();
        mToneLp.Finish();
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
            const float grit = mGrit.Next();
            const float clockStep = mClockStep.Next();
            const float makeup = mMakeup.Next();
            const float driveBias = mDriveBias.Next();

            if (mFilterRamp > 0)
            {
                StepFilterRamp();
            }

            const double pre = mPreDelay.Next();
            float feedL = mPreL.ReadHermite(pre);
            float feedR = mPreR.ReadHermite(pre);
            mPreL.Write(inL);
            mPreR.Write(inR);

            // Vintage input anti-alias LP + HP + gentle compander warmth before the ADC.
            feedL = static_cast<float>(mPreFilterState[0][0].Process(
                mInputHp.current, mPreFilterState[0][1].Process(mAntiAlias.current, static_cast<double>(feedL))));
            feedR = static_cast<float>(mPreFilterState[1][0].Process(
                mInputHp.current, mPreFilterState[1][1].Process(mAntiAlias.current, static_cast<double>(feedR))));

            const float satDrive = 0.35f * driveBias + 0.55f * grit;

            if (satDrive > 1.0e-4f)
            {
                const float g = 1.0f + satDrive * 2.2f;
                const float sL = delay_line::AsymSaturate(feedL * g, 0.95f, 0.1f) / (1.0f + satDrive * 0.95f);
                const float sR = delay_line::AsymSaturate(feedR * g, 0.95f, 0.1f) / (1.0f + satDrive * 0.95f);
                const float blend = std::min(1.0f, satDrive * 4.0f);
                feedL += blend * (sL - feedL);
                feedR += blend * (sR - feedR);
            }

            float wetL = 0.0f;
            float wetR = 0.0f;
            mTank.Process(feedL, feedR, wetL, wetR);

            // Vintage DAC stage: sample-rate clock hold + bit-depth quantization, followed by
            // analog reconstruction low-pass filter.
            if (clockStep < 0.999f)
            {
                mClockPhase += clockStep;

                if (mClockPhase >= 1.0f)
                {
                    mClockPhase -= std::floor(mClockPhase);
                    UpdateQuantizeCache(grit);
                    mHeldL = QuantizeCached(wetL, grit);
                    mHeldR = QuantizeCached(wetR, grit);
                }

                wetL = mHeldL;
                wetR = mHeldR;
            }
            else
            {
                UpdateQuantizeCache(grit);
                wetL = QuantizeCached(wetL, grit);
                wetR = QuantizeCached(wetR, grit);
                mHeldL = wetL;
                mHeldR = wetR;
                mClockPhase = 0.0f;
            }

            wetL = static_cast<float>(mPostFilterState[0][0].Process(
                       mReconLp.current, mPostFilterState[0][1].Process(mToneLp.current, static_cast<double>(wetL)))) *
                   makeup;
            wetR = static_cast<float>(mPostFilterState[1][0].Process(
                       mReconLp.current, mPostFilterState[1][1].Process(mToneLp.current, static_cast<double>(wetR)))) *
                   makeup;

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
        const std::size_t index = FindParamSpec(lofi_reverb::kParams, key);

        if (index == lofi_reverb::kParamCount || !IsFinite(value))
        {
            return;
        }

        const double normalised = NormaliseParamValue(lofi_reverb::kParams[index], value);

        if (normalised == mValues[index])
        {
            return;
        }

        mValues[index] = normalised;

        if (mPrepared && mHasProcessed && !mDirty)
        {
            if (index == lofi_reverb::kMix)
            {
                mMix.SetTarget(static_cast<float>(normalised));
                return;
            }

            if (index == lofi_reverb::kWidth)
            {
                mWidth.SetTarget(static_cast<float>(normalised));
                return;
            }

            if (index == lofi_reverb::kOutputGain)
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
        const std::size_t index = FindParamSpec(lofi_reverb::kParams, key);
        return index == lofi_reverb::kParamCount ? 0.0 : mValues[index];
    }

    [[nodiscard]] std::string GetType() const override
    {
        return "reverb_lofi";
    }

    [[nodiscard]] std::string GetCategory() const override
    {
        return "reverb";
    }

  private:
    static constexpr double kMaxPreDelayMs = 250.0;

    void UpdateQuantizeCache(float grit) noexcept
    {
        if (grit <= 1.0e-4f || grit == mCachedGrit)
        {
            return;
        }

        mCachedGrit = grit;
        const float bits = 15.0f - 8.5f * grit;
        mQuantLevels = std::pow(2.0f, bits - 1.0f);
        mQuantInvLevels = 1.0f / mQuantLevels;
        mQuantBlend = std::min(1.0f, grit * 3.0f);
    }

    /// Smoothly blends from clean float (grit = 0) to 12-bit (0.45) down to ~6.5-bit (1.0).
    /// Zero maps strictly to zero so digital silence stays silent.
    [[nodiscard]] float QuantizeCached(float sample, float grit) const noexcept
    {
        if (grit <= 1.0e-4f || sample == 0.0f)
        {
            return sample;
        }

        const float q = std::round(sample * mQuantLevels) * mQuantInvLevels;
        return sample + mQuantBlend * (q - sample);
    }

    void ApplySettings(bool snap) noexcept
    {
        if (!mPrepared)
        {
            return;
        }

        const auto modelIdx =
            static_cast<std::size_t>(std::clamp(static_cast<int>(std::lround(mValues[lofi_reverb::kModel])), 0, 3));
        const lofi_reverb::Voicing& v = lofi_reverb::kVoicings[modelIdx];
        const double fs = mSampleRate;

        const double decay = mValues[lofi_reverb::kDecay];
        const double preMs = mValues[lofi_reverb::kPreDelay];
        const double tone = mValues[lofi_reverb::kTone];
        const double clockHz = mValues[lofi_reverb::kClock];
        const double grit = mValues[lofi_reverb::kGrit];
        const double mod = mValues[lofi_reverb::kMod];

        mTank.Configure(v, decay, tone, mod, snap);

        mPreDelay.SetTarget(preMs * 0.001 * fs + delay_line::kMinHermiteDelay);
        mMix.SetTarget(static_cast<float>(mValues[lofi_reverb::kMix]));
        mWidth.SetTarget(static_cast<float>(mValues[lofi_reverb::kWidth]));
        mOutputGain.SetTarget(static_cast<float>(std::pow(10.0, mValues[lofi_reverb::kOutputGain] / 20.0)));
        mGrit.SetTarget(static_cast<float>(grit));
        mClockStep.SetTarget(static_cast<float>(std::clamp(clockHz / std::max(1.0, fs), 0.02, 1.0)));
        mMakeup.SetTarget(static_cast<float>(std::pow(10.0, v.makeupDb / 20.0)));
        mDriveBias.SetTarget(v.driveBias);

        // Anti-alias and reconstruction cutoffs track the vintage internal clock rate.
        const double aaHz = std::min(0.42 * clockHz, 0.44 * fs);
        const double reconHz = std::min(0.45 * clockHz, 0.45 * fs);
        const double toneHz = 1200.0 * std::pow(15000.0 / 1200.0, tone);

        mInputHp.target = biquad::HighPass(v.hpHz, biquad::kButterworthQ, fs);
        mAntiAlias.target = biquad::LowPass(aaHz, biquad::kButterworthQ, fs);
        mReconLp.target = biquad::LowPass(reconHz, 0.78, fs);
        mToneLp.target = biquad::LowPass(toneHz, 0.65, fs);

        if (snap)
        {
            mPreDelay.Snap(mPreDelay.Target());
            mInputHp.Finish();
            mAntiAlias.Finish();
            mReconLp.Finish();
            mToneLp.Finish();
            mFilterRamp = 0;
            SnapSmoothers();
        }
        else
        {
            mInputHp.Begin(mFilterRampSamples);
            mAntiAlias.Begin(mFilterRampSamples);
            mReconLp.Begin(mFilterRampSamples);
            mToneLp.Begin(mFilterRampSamples);
            mFilterRamp = mFilterRampSamples;
        }
    }

    void SnapSmoothers() noexcept
    {
        mMix.Snap(mMix.Target());
        mWidth.Snap(mWidth.Target());
        mOutputGain.Snap(mOutputGain.Target());
        mGrit.Snap(mGrit.Target());
        mClockStep.Snap(mClockStep.Target());
        mMakeup.Snap(mMakeup.Target());
        mDriveBias.Snap(mDriveBias.Target());
    }

    void StepFilterRamp() noexcept
    {
        if (--mFilterRamp == 0)
        {
            mInputHp.Finish();
            mAntiAlias.Finish();
            mReconLp.Finish();
            mToneLp.Finish();
            return;
        }

        mInputHp.Advance();
        mAntiAlias.Advance();
        mReconLp.Advance();
        mToneLp.Advance();
    }

    std::array<double, lofi_reverb::kParamCount> mValues{};
    delay_line::FractionalDelayLine mPreL;
    delay_line::FractionalDelayLine mPreR;
    delay_line::GlideRamp mPreDelay;
    lofi_reverb::DattorroTank mTank;

    biquad::Ramp mInputHp;
    biquad::Ramp mAntiAlias;
    biquad::Ramp mReconLp;
    biquad::Ramp mToneLp;
    int mFilterRamp = 0;
    int mFilterRampSamples = 1;
    std::array<std::array<biquad::State, 2>, 2> mPreFilterState{};
    std::array<std::array<biquad::State, 2>, 2> mPostFilterState{};

    float mClockPhase = 0.0f;
    float mHeldL = 0.0f;
    float mHeldR = 0.0f;
    float mCachedGrit = -1.0f;
    float mQuantLevels = 16384.0f;
    float mQuantInvLevels = 1.0f / 16384.0f;
    float mQuantBlend = 0.0f;

    reverb::Smoothed mMix, mWidth, mOutputGain, mGrit, mClockStep, mMakeup, mDriveBias;
    bool mPrepared = false;
    bool mHasProcessed = false;
    bool mDirty = true;
    bool mHeld = false;
};

inline void RegisterLoFiReverbEffect()
{
    EffectTypeInfo info;
    info.type = EffectGuids::kReverbLoFi;
    info.aliases = {"reverb_lofi"};
    info.displayName = "Vintage Digital Reverb";
    info.category = "reverb";
    info.description = "Early-digital & lo-fi reverb with Dattorro figure-8 tank, sample-rate clock and DAC grit";
    info.requiresResource = false;
    info.parameters = BuildParameterDefs(lofi_reverb::kParams);
    info.presets = lofi_reverb::FactoryPresets(info.parameters);

    EffectRegistry::Instance().Register(info.type, info, []() { return std::make_unique<LoFiReverbEffect>(); });
}
} // namespace guitarfx
