#pragma once

#include "dsp/ChordAnalyser.h"
#include "dsp/ChordShifterKernels.h"

#include <algorithm>
#include <bit>
#include <cmath>
#include <complex>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <utility>
#include <vector>

namespace guitarfx
{
/**
 * Shifts a sustained chord partial by partial, 20 ms late: what SpliceTransposer
 * hands a chord to, when no splice of its waveform is clean. A chord has no common period, so
 * every jump of a delay-line tap leaves some of its strings out of step, which is heard as
 * flutter. Here each partial is moved on its own and nothing jumps.
 *
 *  - The window is lopsided: a long rise, for the resolution to tell a chord's strings apart, and
 *    a short fall, so the delay is the synthesis window's and not the analysis window's (Mauler
 *    and Martin, "A low delay, variable resolution, perfect reconstruction spectral
 *    analysis-synthesis system", 2007).
 *  - Each spectral peak and the bins around it move as one piece and turn by one phase, which
 *    keeps the partial's shape (Laroche and Dolson, "New phase-vocoder techniques for
 *    pitch-shifting, harmonizing and other exotic effects", 1999).
 *  - It starts from a delay-line tap. The tap's read position is a known line in time, so every
 *    partial starts at the phase the tap will be playing, and a short crossfade between the two
 *    is coherent. Align() finds the tap position for the way back.
 *
 * It is dull on attacks, as any shifter with a window this long is. The caller keeps those.
 *
 * To spread the work, the caller Arm()s it LeadSamples() before it is to be heard. It then runs
 * silently, one frame each hop, and IsReady() says when every frame that reaches the output is in
 * place. Usage per sample: Write() always; Process() while IsRunning().
 *
 * The analysis is ChordAnalyser's. Shifters of the same input can be given one to share, which leaves
 * each only its own resynthesis to do.
 *
 * Nothing allocates after Prepare(), and the output does not depend on the block size.
 * docs/transpose-engine.md records the measurements.
 */
class ChordShifter
{
  public:
    /// With `shared`, frames come from that analyser. It has to be prepared for sharing first and
    /// outlive this, and its owner does its Write() and Reset(). Otherwise it has its own.
    void Prepare(double sampleRate, ChordAnalyser* shared = nullptr)
    {
        mState = State::Stopped;

        if (shared)
        {
            mOwn.reset();
            mInput = shared;
        }
        else
        {
            mOwn = std::make_unique<ChordAnalyser>();
            mOwn->Prepare(sampleRate, false);
            mInput = mOwn.get();
        }

        mHop = mInput->Hop();
        mSynthesis = mInput->SynthesisSize();
        mSize = mInput->Size();
        mBins = mInput->Bins();

        const std::size_t overlap = std::bit_ceil(static_cast<std::size_t>(mSynthesis + mHop + 16));
        mOverlapMask = static_cast<std::int64_t>(overlap) - 1;

        for (auto& ring : mOverlapAdd)
        {
            ring.assign(overlap, 0.0f);
        }

        mShifted.assign(static_cast<std::size_t>(mBins) + 1, Complex{});
        const std::size_t peaks = mInput->MaxPeaks();
        mTurns.assign(peaks, 0.0);
        mPreviousTurns.assign(peaks, 0.0);
        mAngle.assign(peaks, 0.0f);
        mCosine.assign(peaks, 0.0f);
        mSine.assign(peaks, 0.0f);

        // Whatever makes the product with the analysis window a Hann window, so the overlap adds to one.
        mSynthesisWindow.resize(static_cast<std::size_t>(mSynthesis));

        for (int i = 0; i < mSynthesis; ++i)
        {
            const double hann = 0.5 - 0.5 * std::cos(kTau * (i + 0.5) / mSynthesis);
            const double analysis = mInput->WindowEnd()[i];
            mSynthesisWindow[static_cast<std::size_t>(i)] =
                static_cast<float>(hann / analysis / (kOverlap * 0.5) / mSize);
        }

        Reset();
    }

    [[nodiscard]] bool IsPrepared() const noexcept
    {
        return mInput != nullptr;
    }

    /// Forgets the input, unless it is shared, and stops.
    void Reset() noexcept
    {
        Stop();

        if (mOwn)
        {
            mOwn->Reset();
        }
    }

    /// Records one input sample. Call it for every sample, running or not: a chord is taken up from
    /// this history. The input has to be finite. A shared analyser is written by its owner instead.
    void Write(float left, float right) noexcept
    {
        if (mOwn)
        {
            mOwn->Write(left, right);
        }
    }

    /// How long before it is to be heard Arm() has to be called, for no two frames to fall together.
    [[nodiscard]] int LeadSamples() const noexcept
    {
        return mSynthesis + 2;
    }

    /// Starts running silently, `due` samples before the change-over. The tap to take over from reads
    /// `tapDelay` samples behind the newest input now and moves at `ratio`: its line is known until it
    /// next jumps, so the partials can be started on it this early. With less than LeadSamples() left,
    /// the first frames are dated back and caught up with one at a time.
    void Arm(double tapDelay, double ratio, double due) noexcept
    {
        Stop();
        const std::int64_t now = mInput->Now();
        // On this very sample, unless another shifter of a shared analyser is running already.
        const std::int64_t newest = mInput->Join();
        const double ahead = due + static_cast<double>(now - newest);
        const int late = static_cast<int>(std::ceil(std::max(0.0, LeadSamples() - ahead) / mHop));

        for (auto& ring : mOverlapAdd)
        {
            std::fill(ring.begin(), ring.end(), 0.0f);
        }

        mState = State::Armed;
        mStarting = true;
        mFrames = 0;
        mNextEnd = newest - static_cast<std::int64_t>(late) * mHop;
        // Only for its spectrum: a partial's frequency is read from the phase between two frames.
        mInput->Spectrum(mNextEnd);
        ScheduleNextFrame();
        // The tap's line: input position = mTapAt + ratio * time.
        mTapAt = static_cast<double>(now) - tapDelay - ratio * static_cast<double>(now);
    }

    /// Running silently, ahead of being heard.
    [[nodiscard]] bool IsArmed() const noexcept
    {
        return mState == State::Armed;
    }

    /// Every frame that reaches the output from here on is in place.
    [[nodiscard]] bool IsReady() const noexcept
    {
        return mState == State::Armed && mFrames >= kOverlap && mNextEnd > mInput->Now();
    }

    /// Being heard.
    [[nodiscard]] bool IsHeard() const noexcept
    {
        return mState == State::Heard;
    }

    [[nodiscard]] bool IsRunning() const noexcept
    {
        return mState != State::Stopped;
    }

    void Engage() noexcept
    {
        mState = State::Heard;
    }

    void Stop() noexcept
    {
        if (IsRunning())
        {
            mInput->Leave();
        }

        mState = State::Stopped;
    }

    /// One output sample, for the input written so far. Call it once per Write() while running.
    void Process(double ratio, float& left, float& right) noexcept
    {
        const std::int64_t now = mInput->Now();

        if (now >= mNextFrame)
        {
            Synthesise(mNextEnd, ratio, mTapAt + ratio * static_cast<double>(now));
            ScheduleNextFrame();
            ++mFrames;
        }

        const auto at = static_cast<std::size_t>((now - mSynthesis + 1) & mOverlapMask);
        left = std::exchange(mOverlapAdd[0][at], 0.0f);
        right = std::exchange(mOverlapAdd[1][at], 0.0f);
    }

    /// The tap delay in [low, high] whose waveform is most nearly in phase, partial by partial, with
    /// what is playing now; of near-equal ones the shallowest. `coherence` is 1 when every partial
    /// lines up.
    [[nodiscard]] double Align(double ratio, double low, double high, double& coherence) const noexcept
    {
        struct Partial
        {
            double advance = 0.0;
            double power = 0.0;
            double phase = 0.0;
            double cosine = 0.0;
            double sine = 0.0;
            double stepCosine = 1.0;
            double stepSine = 0.0;
        };

        constexpr int kPartials = 24;
        constexpr double kStep = 4.0;
        Partial loudest[kPartials];
        int count = 0;

        const ChordAnalyser::Frame& frame = mInput->Recent(mLastEnd);
        const std::size_t peaks = mFrames > 0 ? frame.count : 0;

        for (std::size_t p = 0; p < peaks; ++p)
        {
            const Peak& peak = frame.peaks[p];
            int at = count;

            if (count < kPartials)
            {
                ++count;
            }
            else if (peak.power > loudest[kPartials - 1].power)
            {
                at = kPartials - 1;
            }
            else
            {
                continue;
            }

            for (; at > 0 && loudest[at - 1].power < peak.power; --at)
            {
                loudest[at] = loudest[at - 1];
            }

            loudest[at] = {peak.advance / mHop, peak.power, mPreviousTurns[p]};
        }

        const double centre = CentreOf(mLastEnd);
        const double now = static_cast<double>(mInput->Now());
        const double ahead = ratio * (centre + mSynthesis - 1.0 - now) + now - centre;
        double total = 1.0e-30;

        for (int i = 0; i < count; ++i)
        {
            Partial& partial = loudest[i];
            const double angle = partial.phase - partial.advance * (ahead - low);
            total += partial.power;
            partial.cosine = partial.power * std::cos(angle);
            partial.sine = partial.power * std::sin(angle);
            partial.stepCosine = std::cos(kStep * partial.advance);
            partial.stepSine = std::sin(kStep * partial.advance);
        }

        double best = -2.0;
        double bestDelay = low;

        for (double delay = low; delay <= high; delay += kStep)
        {
            double sum = 0.0;

            for (int i = 0; i < count; ++i)
            {
                Partial& partial = loudest[i];
                sum += partial.cosine;
                const double cosine = partial.cosine * partial.stepCosine - partial.sine * partial.stepSine;
                partial.sine = partial.cosine * partial.stepSine + partial.sine * partial.stepCosine;
                partial.cosine = cosine;
            }

            if (sum / total > best + 0.01)
            {
                best = sum / total;
                bestDelay = delay;
            }
        }

        coherence = std::clamp(best, 0.0, 1.0);
        return bestDelay;
    }

  private:
    using Complex = ChordAnalyser::Complex;
    using Peak = ChordAnalyser::Peak;
    static constexpr double kTau = ChordAnalyser::kTau;
    static constexpr int kOverlap = ChordAnalyser::kOverlap;

    enum class State
    {
        Stopped,
        Armed,
        Heard
    };

    [[nodiscard]] static double Wrap(double phase) noexcept
    {
        return phase - kTau * chordkernels::Nearest(phase / kTau);
    }

    /// The input time a frame's phases are measured at: the centre of its synthesis window.
    [[nodiscard]] double CentreOf(std::int64_t end) const noexcept
    {
        return static_cast<double>(end - mSynthesis / 2 + 1);
    }

    /// The next frame ends a hop after the last, and is made then; one already late waits a fifth of a
    /// hop, so that catching up never makes two on one sample.
    void ScheduleNextFrame() noexcept
    {
        mNextEnd += mHop;
        mNextFrame = std::max(mNextEnd, mInput->Now() + mHop / 5);
    }

    /// Moves the frame's partials to the shifted pitch and adds them to the output. `tap` is the input
    /// position the tap reads now, which the first frame's partials start in phase with.
    void Synthesise(std::int64_t end, double ratio, double tap) noexcept
    {
        const ChordAnalyser::Frame& frame = mInput->Partials(end);
        const ChordAnalyser::Frame& before = mInput->Recent(end - mHop);
        const std::size_t count = frame.count;
        const std::size_t previousCount = mStarting ? 0 : before.count;
        const double centre = CentreOf(end);
        const double heard = tap + ratio * (centre + mSynthesis - 1.0 - static_cast<double>(mInput->Now()));
        std::size_t was = 0;

        for (std::size_t i = 0; i < count; ++i)
        {
            const Peak& peak = frame.peaks[i];
            double turn = 0.0;

            if (mStarting)
            {
                turn = Wrap(peak.advance / mHop * (heard - centre));
            }
            else
            {
                // Carries on from the partial whose bins this one is in.
                while (was < previousCount && before.peaks[was].high <= peak.bin)
                {
                    ++was;
                }

                const bool known = was < previousCount && before.peaks[was].low <= peak.bin;
                turn = Wrap((known ? mPreviousTurns[was] : 0.0) + (ratio - 1.0) * peak.advance);
            }

            mTurns[i] = turn;
            mAngle[i] = static_cast<float>(turn);
        }

        for (std::size_t i = 0; i < count; ++i)
        {
            mCosine[i] = std::cos(mAngle[i]);
        }

        for (std::size_t i = 0; i < count; ++i)
        {
            mSine[i] = std::sin(mAngle[i]);
        }

        for (int channel = 0; channel < (frame.same ? 1 : 2); ++channel)
        {
            std::fill(mShifted.begin(), mShifted.end(), Complex{});
            const float* in = reinterpret_cast<const float*>(frame.spectrum[channel].data());
            float* out = reinterpret_cast<float*>(mShifted.data());

            for (std::size_t i = 0; i < count; ++i)
            {
                const Peak& peak = frame.peaks[i];
                const int move = chordkernels::Nearest((ratio - 1.0) * mSize / kTau * (peak.advance / mHop));
                const int low = std::max(peak.low, 1 - move);
                const int bins = std::min(peak.high, mBins - move) - low;

                if (bins > 0)
                {
                    chordkernels::AddRotated(out + 2 * (low + move), in + 2 * low, bins, mCosine[i], mSine[i]);
                }
            }

            mInput->Transform().Inverse(mShifted.data());
            OverlapAdd(end, channel, frame.same ? 2 : channel + 1);
        }

        std::swap(mTurns, mPreviousTurns);
        mStarting = false;
        mLastEnd = end;
    }

    /// Adds the transform's result to the outputs [first, last).
    void OverlapAdd(std::int64_t end, int first, int last) noexcept
    {
        const float* result = mInput->Transform().GetResult();
        const int half = mSynthesis / 2;
        const int ringSize = static_cast<int>(mOverlapMask) + 1;

        // A frame being caught up with reaches back before the next sample to be played. That part
        // must not be written: it would stay in the ring and sound one lap later.
        for (int i = static_cast<int>(std::max<std::int64_t>(0, mInput->Now() - end)); i < mSynthesis;)
        {
            const int at = static_cast<int>((end - mSynthesis + 1 + i) & mOverlapMask);
            const int run = std::min(ringSize - at, (i < half ? half : mSynthesis) - i);
            const float* in = result + (i < half ? mSize - half + i : i - half);
            const float* window = mSynthesisWindow.data() + i;

            for (int channel = first; channel < last; ++channel)
            {
                float* out = mOverlapAdd[channel].data() + at;

                for (int j = 0; j < run; ++j)
                {
                    out[j] += in[j] * window[j];
                }
            }

            i += run;
        }
    }

    int mHop = 240;
    int mSynthesis = 960;
    int mSize = 8192;
    int mBins = 4096;
    ChordAnalyser* mInput = nullptr;
    std::unique_ptr<ChordAnalyser> mOwn; ///< what mInput is, unless it is shared
    std::vector<float> mSynthesisWindow;
    std::vector<float> mOverlapAdd[2];
    std::int64_t mOverlapMask = 0;

    State mState = State::Stopped;
    bool mStarting = true;
    int mFrames = 0;
    std::int64_t mNextEnd = 0;   ///< the input index the next frame ends at
    std::int64_t mNextFrame = 0; ///< the one it is made at
    std::int64_t mLastEnd = 0;
    double mTapAt = 0.0;

    /// The phase each partial of the frame is turned by, and of the frame before.
    std::vector<double> mTurns;
    std::vector<double> mPreviousTurns;
    std::vector<Complex> mShifted;
    std::vector<float> mAngle;
    std::vector<float> mCosine;
    std::vector<float> mSine;
};
} // namespace guitarfx
