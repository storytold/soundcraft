#pragma once

#include "dsp/WaveformHistory.h"

#include <algorithm>
#include <cmath>
#include <cstdint>

namespace guitarfx
{
/**
 * SpliceTransposer's search for its next jump: scores the jumps on offer by how well the waveform
 * there matches the one the tap is playing, a few candidates per sample, then refines the best to
 * a fraction of a sample.
 *
 * Jumps are in samples the read position moves forward (the delay drops by as much), relative to
 * the position the search began at. Nothing allocates.
 */
class SpliceSearch
{
  public:
    /// Still scoring candidates.
    [[nodiscard]] bool IsActive() const noexcept
    {
        return mActive;
    }

    /// Finished, and not yet used.
    [[nodiscard]] bool IsReady() const noexcept
    {
        return mReady;
    }

    /// The best jump, refined. Valid once ready.
    [[nodiscard]] double Jump() const noexcept
    {
        return mJump;
    }

    /// The best jump's match: normalised correlation, 1 when the waveforms are the same.
    [[nodiscard]] double Match() const noexcept
    {
        return mBestMatch;
    }

    /// The pitch ratio the search was begun at.
    [[nodiscard]] double PlannedRate() const noexcept
    {
        return mPlannedRate;
    }

    /// The result is taken: no longer ready.
    void Take() noexcept
    {
        mReady = false;
    }

    /// Starts scoring the jumps [lowJump, highJump] against the waveform ending at `from`, spread
    /// over `lead` samples (0: all at once). With `atSplice` above zero the score is mismatch per
    /// sample of run, for a splice taken at that delay; otherwise it is the plain match.
    void Begin(const WaveformHistory& history, std::int64_t from, double lowJump, double highJump, int lead,
               double atSplice, double rate) noexcept
    {
        *this = {};
        mFrom = from;
        mFromEnergy = WaveformHistory::Energy(history.Coarse(from), history.CoarseLength());
        // A candidate's window has to be in the decimated history already.
        const std::int64_t ceilingJump = history.NewestCoarse() - from;
        mLowJump = static_cast<std::int64_t>(std::ceil(lowJump));
        mHighJump = std::min(static_cast<std::int64_t>(std::floor(highJump)), ceilingJump);

        if (mHighJump < mLowJump)
        {
            mHighJump = mLowJump = std::min(mLowJump, ceilingJump);
        }

        mNext = mLowJump;
        mAtSplice = atSplice;
        mPlannedRate = rate;
        mBestScore = 1.0e30;
        mBestJump = mLowJump;
        mActive = true;
        const std::int64_t candidates = (mHighJump - mLowJump) / history.Decimation() + 1;
        mPerSample = lead > 0 ? static_cast<int>((candidates + lead - 1) / lead) : static_cast<int>(candidates);
    }

    /// Scores one sample's share of the candidates. `runEnd` is the delay at which a tap drifting
    /// at `rate` has to jump again: the window's end shifting down, the guard shifting up.
    void Step(const WaveformHistory& history, double rate, double runEnd) noexcept
    {
        const float* reference = history.Coarse(mFrom);
        const int length = history.CoarseLength();

        for (int count = mPerSample; count > 0 && mNext <= mHighJump; --count)
        {
            const std::int64_t jump = mNext;
            const double match =
                WaveformHistory::Correlate(reference, mFromEnergy, history.Coarse(mFrom + jump), length);
            double score = -match;

            if (mAtSplice > 0.0)
            {
                // Mismatch per sample of run the jump buys: from where the tap lands to where it
                // next has to jump.
                const double landing = mAtSplice - static_cast<double>(jump);
                const double run = rate < 1.0 ? runEnd - landing : landing - runEnd;
                score = (1.0 - match) / std::max(1.0, run);
            }

            if (score < mBestScore)
            {
                mBestScore = score;
                mBestJump = jump;
                mBestMatch = match;
            }

            mNext += history.Decimation();
        }

        if (mNext > mHighJump)
        {
            mJump = Refine(history, mFrom, mBestJump, mLowJump, mHighJump);
            mActive = false;
            mReady = true;
        }
    }

    /// The jump in [lowJump, highJump] whose waveform best matches the one ending at `from`,
    /// searched at once.
    static double BestMatchJump(const WaveformHistory& history, std::int64_t from, double lowJump, double highJump,
                                double& match) noexcept
    {
        SpliceSearch search;
        search.Begin(history, from, lowJump, highJump, 0, 0.0, 1.0);
        search.Step(history, 1.0, 0.0);
        match = search.mBestMatch;
        return search.mJump;
    }

  private:
    /// The best jump within two decimation steps of `coarse`, at the full rate: the best whole
    /// sample, then a parabola through it and its neighbours. A period is rarely a whole number
    /// of samples, and two octaves down the splices come often enough for the rounding to be
    /// heard as a few cents.
    [[nodiscard]] static double Refine(const WaveformHistory& history, std::int64_t from, std::int64_t coarse,
                                       std::int64_t low, std::int64_t high) noexcept
    {
        const std::int64_t newest = history.Newest();
        const int length = history.FineLength();
        const float* reference = history.Fine(from);
        const double energy = WaveformHistory::Energy(reference, length);
        const std::int64_t reach = 2 * history.Decimation();
        const auto matchAt = [&](std::int64_t jump) {
            return WaveformHistory::Correlate(reference, energy, history.Fine(from + jump), length);
        };
        const std::int64_t first = std::max(low, coarse - reach);
        const std::int64_t last = std::min({high, coarse + reach, newest - from});
        std::int64_t best = std::min(coarse, last);
        double bestMatch = -2.0;

        for (std::int64_t jump = first; jump <= last; ++jump)
        {
            const double match = matchAt(jump);

            if (match > bestMatch)
            {
                bestMatch = match;
                best = jump;
            }
        }

        if (best <= first || best >= last)
        {
            return static_cast<double>(best);
        }

        const double before = matchAt(best - 1);
        const double after = matchAt(best + 1);
        const double curvature = before - 2.0 * bestMatch + after;
        const double offset = curvature < -1.0e-12 ? 0.5 * (before - after) / curvature : 0.0;
        return static_cast<double>(best) + std::clamp(offset, -0.5, 0.5);
    }

    bool mActive = false;
    bool mReady = false;
    double mAtSplice = 0.0; ///< the delay the splice is planned at; 0 scores the plain match
    std::int64_t mFrom = 0;
    double mFromEnergy = 0.0;
    std::int64_t mLowJump = 0;
    std::int64_t mHighJump = 0;
    std::int64_t mNext = 0;
    int mPerSample = 1;
    double mPlannedRate = 1.0;
    double mBestScore = 0.0;
    double mBestMatch = 0.0;
    std::int64_t mBestJump = 0;
    double mJump = 0.0; ///< the refined jump, to a fraction of a sample
};
} // namespace guitarfx
