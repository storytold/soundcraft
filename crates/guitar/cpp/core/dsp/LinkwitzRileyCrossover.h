#pragma once

#include "dsp/BiquadDesign.h"
#include "dsp/FiniteCheck.h"

#include <algorithm>
#include <array>
#include <cstddef>

/**
 * A multi-band split for the multi-band effects (the Multi-band Gate, Compressor and Distortion):
 * fourth-order Linkwitz-Riley crossovers in a cascade with all-pass compensation, so the bands
 * sum to a single all-pass of the input, flat in level, whenever every band is at unity.
 *
 * Why not a split by subtraction: it adds back exactly, but its bands leak at about 6 dB/octave,
 * so a 1 kHz note reads only 8 dB down in a band above 6 kHz. LR4 bands fall 24 dB/octave.
 */
namespace guitarfx::lr_crossover
{
/// A crossover the player moves is kept at least this ratio above the one below it (a third of
/// an octave), so a band never closes up whatever order the knobs are in.
inline constexpr double kMinSplitRatio = 1.2599210498948732;

/// The crossovers as an effect uses them: each at least kMinSplitRatio above the one below,
/// pushed up from the lowest, and the top one pulled back under `nyquistGuardHz` (pulling the
/// ones below with it) so no split lands past what the sample rate can hold.
template <std::size_t kSplits>
[[nodiscard]] std::array<double, kSplits> OrderedSplits(std::array<double, kSplits> hz, double nyquistGuardHz)
{
    for (std::size_t split = 1; split < kSplits; ++split)
    {
        hz[split] = std::max(hz[split], hz[split - 1] * kMinSplitRatio);
    }

    hz[kSplits - 1] = std::min(hz[kSplits - 1], nyquistGuardHz);

    for (std::size_t split = kSplits - 1; split > 0; --split)
    {
        hz[split - 1] = std::min(hz[split - 1], hz[split] / kMinSplitRatio);
    }

    return hz;
}

/// What the crossover's channels share: per split, one Butterworth section of the Linkwitz-Riley
/// low-pass and high-pass (each runs it twice) and the all-pass the two add up to.
template <int kBands> struct Design
{
    static constexpr int kSplits = kBands - 1;

    std::array<BiquadCoefficients, kSplits> lowPass;
    std::array<BiquadCoefficients, kSplits> highPass;
    std::array<BiquadCoefficients, kSplits> allPass;

    /// `splitHz` low to high.
    void Prepare(const std::array<double, kSplits>& splitHz, double sampleRate)
    {
        for (std::size_t split = 0; split < kSplits; ++split)
        {
            PrepareSplit(static_cast<int>(split), splitHz[split], sampleRate);
        }
    }

    /// Redesigns one split immediately, snapping any in-progress ramp on it.
    void PrepareSplit(int split, double hz, double sampleRate)
    {
        const auto index = static_cast<std::size_t>(split);
        lowPass[index] = biquad::LowPass(hz, biquad::kButterworthQ, sampleRate);
        highPass[index] = biquad::HighPass(hz, biquad::kButterworthQ, sampleRate);
        allPass[index] = biquad::AllPass(hz, biquad::kButterworthQ, sampleRate);
        mLowPassRamp[index].current = lowPass[index];
        mLowPassRamp[index].target = lowPass[index];
        mHighPassRamp[index].current = highPass[index];
        mHighPassRamp[index].target = highPass[index];
        mAllPassRamp[index].current = allPass[index];
        mAllPassRamp[index].target = allPass[index];
        mSplitRampRemaining[index] = 0;
        RecomputeRamping();
    }

    /// Starts a smooth linear coefficient ramp for one split over `rampSamples`.
    void StartSplitRamp(int split, double hz, double sampleRate, int rampSamples)
    {
        if (rampSamples <= 1)
        {
            PrepareSplit(split, hz, sampleRate);
            return;
        }

        const auto index = static_cast<std::size_t>(split);
        mLowPassRamp[index].current = lowPass[index];
        mLowPassRamp[index].target = biquad::LowPass(hz, biquad::kButterworthQ, sampleRate);
        mLowPassRamp[index].Begin(rampSamples);

        mHighPassRamp[index].current = highPass[index];
        mHighPassRamp[index].target = biquad::HighPass(hz, biquad::kButterworthQ, sampleRate);
        mHighPassRamp[index].Begin(rampSamples);

        mAllPassRamp[index].current = allPass[index];
        mAllPassRamp[index].target = biquad::AllPass(hz, biquad::kButterworthQ, sampleRate);
        mAllPassRamp[index].Begin(rampSamples);

        mSplitRampRemaining[index] = rampSamples;
        mAnyRamping = true;
    }

    [[nodiscard]] bool IsRamping() const noexcept
    {
        return mAnyRamping;
    }

    void AdvanceRamp() noexcept
    {
        bool any = false;

        for (std::size_t split = 0; split < kSplits; ++split)
        {
            int& rem = mSplitRampRemaining[split];

            if (rem <= 0)
            {
                continue;
            }

            if (--rem == 0)
            {
                mLowPassRamp[split].Finish();
                mHighPassRamp[split].Finish();
                mAllPassRamp[split].Finish();
            }
            else
            {
                mLowPassRamp[split].Advance();
                mHighPassRamp[split].Advance();
                mAllPassRamp[split].Advance();
                any = true;
            }

            lowPass[split] = mLowPassRamp[split].current;
            highPass[split] = mHighPassRamp[split].current;
            allPass[split] = mAllPassRamp[split].current;
        }

        mAnyRamping = any;
    }

  private:
    void RecomputeRamping() noexcept
    {
        mAnyRamping = false;

        for (int rem : mSplitRampRemaining)
        {
            if (rem > 0)
            {
                mAnyRamping = true;
                return;
            }
        }
    }

    std::array<biquad::Ramp, kSplits> mLowPassRamp{};
    std::array<biquad::Ramp, kSplits> mHighPassRamp{};
    std::array<biquad::Ramp, kSplits> mAllPassRamp{};
    std::array<int, kSplits> mSplitRampRemaining{};
    bool mAnyRamping = false;
};

/**
 * One channel of the split. Each crossover takes the lowest band off what the last left; a band
 * that leaves early skips the crossovers above it, so it runs through their all-passes instead.
 */
template <int kBands> class Crossover
{
  public:
    static constexpr int kSplits = kBands - 1;

    /// Low band first.
    void Split(const Design<kBands>& design, double input, std::array<double, kBands>& bands)
    {
        double rest = input;

        for (std::size_t split = 0; split < kSplits; ++split)
        {
            auto& low = mLowPass[split];
            auto& high = mHighPass[split];
            bands[split] = low[1].Process(design.lowPass[split], low[0].Process(design.lowPass[split], rest));
            rest = high[1].Process(design.highPass[split], high[0].Process(design.highPass[split], rest));
        }

        bands[kSplits] = rest;
        std::size_t allPass = 0;

        for (std::size_t band = 0; band + 1 < kSplits; ++band)
        {
            for (std::size_t split = band + 1; split < kSplits; ++split)
            {
                bands[band] = mAllPass[allPass++].Process(design.allPass[split], bands[band]);
            }
        }
    }

    void Reset()
    {
        *this = Crossover{};
    }

    [[nodiscard]] bool IsFinite() const
    {
        for (const auto& sections : mLowPass)
        {
            for (const auto& s : sections)
            {
                if (!guitarfx::IsFinite(s.s1) || !guitarfx::IsFinite(s.s2))
                {
                    return false;
                }
            }
        }

        for (const auto& sections : mHighPass)
        {
            for (const auto& s : sections)
            {
                if (!guitarfx::IsFinite(s.s1) || !guitarfx::IsFinite(s.s2))
                {
                    return false;
                }
            }
        }

        for (const auto& s : mAllPass)
        {
            if (!guitarfx::IsFinite(s.s1) || !guitarfx::IsFinite(s.s2))
            {
                return false;
            }
        }

        return true;
    }

  private:
    /// Band b needs the all-passes of every split above it: (kSplits - 1) + … + 1.
    static constexpr std::size_t kAllPasses = kSplits * (kSplits - 1) / 2;

    std::array<std::array<biquad::State, 2>, kSplits> mLowPass{};
    std::array<std::array<biquad::State, 2>, kSplits> mHighPass{};
    std::array<biquad::State, kAllPasses> mAllPass{};
};
} // namespace guitarfx::lr_crossover
