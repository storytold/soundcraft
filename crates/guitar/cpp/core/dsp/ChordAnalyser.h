#pragma once

#include "dsp/ChordShifterKernels.h"
#include "dsp/RealFFT.h"

#include <algorithm>
#include <bit>
#include <cmath>
#include <complex>
#include <cstddef>
#include <cstdint>
#include <limits>
#include <memory>
#include <vector>

namespace guitarfx
{
/**
 * The half of ChordShifter that does not depend on the shift: the input's history, and the spectrum
 * and partials of the frames taken from it. Several shifters on the same input can share one, and
 * then a frame is analysed once for all of them.
 *
 * Only frames that end on the same sample can be shared, so while any shifter runs, frames end on
 * one grid, a hop apart. A shifter that starts alone starts the grid with it, and so plays exactly
 * as it would with an analyser of its own.
 *
 * Usage: Write() every sample, before any of the shifters' Process(). Audio thread only; nothing
 * allocates after Prepare().
 */
class ChordAnalyser
{
  public:
    using Complex = std::complex<float>;

    static constexpr double kTau = 6.28318530717958647692;
    static constexpr double kWindowSeconds = 0.128;
    static constexpr double kDelaySeconds = 0.020;
    static constexpr int kOverlap = 4;

    /// A partial: its bin, the bins [low, high) that move with it, its phase advance over a hop, and
    /// its power.
    struct Peak
    {
        int bin = 0;
        int low = 0;
        int high = 0;
        double advance = 0.0;
        double power = 0.0;
    };

    struct Frame
    {
        std::int64_t end = kNoFrame;
        bool same = false; ///< the two channels are the same, and only the first is filled in
        bool hasPeaks = false;
        std::size_t count = 0; ///< peaks
        std::vector<Complex> spectrum[2];
        std::vector<Complex> sum;
        std::vector<Peak> peaks;
    };

    /// `shared` keeps enough frames for shifters at different points to share them: one that starts
    /// late catches up from a few hops back. A single shifter needs only the last two.
    void Prepare(double sampleRate, bool shared)
    {
        mHop = std::max(8, static_cast<int>(std::lround(kDelaySeconds * sampleRate / kOverlap)));
        mSynthesis = mHop * kOverlap;
        mAnalysis = std::max(mSynthesis + 16, static_cast<int>(std::lround(kWindowSeconds * sampleRate)));
        mSize = static_cast<int>(std::bit_ceil(static_cast<unsigned>(mAnalysis)));
        mBins = mSize / 2;
        mFFT = std::make_unique<RealFFT>(static_cast<std::size_t>(mSize));

        const std::size_t ring = std::bit_ceil(static_cast<std::size_t>(mAnalysis + mSynthesis + 8 * mHop + 16));
        const auto bins = static_cast<std::size_t>(mBins);
        mRingMask = static_cast<std::int64_t>(ring) - 1;

        for (auto& channel : mRing)
        {
            channel.assign(ring, 0.0f);
        }

        mFrames.assign(shared ? kSharedFrames : 2, Frame{});

        for (Frame& frame : mFrames)
        {
            frame.spectrum[0].assign(bins + 1, Complex{});
            frame.spectrum[1].assign(bins + 1, Complex{});
            frame.sum.assign(bins + 1, Complex{});
            frame.peaks.assign(MaxPeaks(), Peak{});
        }

        mTime.assign(static_cast<std::size_t>(mSize), 0.0f);
        mPower.assign(bins + 1, 0.0f);
        mReal.assign(MaxPeaks(), 0.0f);
        mAngle.assign(MaxPeaks(), 0.0f);

        // A sine rise over all but the last half of the synthesis window, then a cosine fall.
        const int fall = mSynthesis / 2;
        const int rise = mAnalysis - fall;
        mWindow.resize(static_cast<std::size_t>(mAnalysis));

        for (int i = 0; i < mAnalysis; ++i)
        {
            const double value =
                i < rise ? std::sin(0.25 * kTau * (i + 0.5) / rise) : std::cos(0.25 * kTau * (i - rise + 0.5) / fall);
            mWindow[static_cast<std::size_t>(i)] = static_cast<float>(value);
        }

        mRunning = 0;
        Reset();
    }

    [[nodiscard]] bool IsPrepared() const noexcept
    {
        return mFFT != nullptr;
    }

    /// Forgets the input. The shifters using it have to be reset too.
    void Reset() noexcept
    {
        for (auto& ring : mRing)
        {
            std::fill(ring.begin(), ring.end(), 0.0f);
        }

        mNow = -1;
        mLastDiffer = -1;
        StartGrid(0);
    }

    /// Records one input sample, which has to be finite.
    void Write(float left, float right) noexcept
    {
        // Far above any signal, and low enough that no power computed from it overflows.
        constexpr float kLimit = 1.0e6f;
        ++mNow;
        const auto at = static_cast<std::size_t>(mNow & mRingMask);
        mRing[0][at] = std::clamp(left, -kLimit, kLimit);
        mRing[1][at] = std::clamp(right, -kLimit, kLimit);
        mLastDiffer = left != right ? mNow : mLastDiffer;
    }

    /// The newest input sample's index.
    [[nodiscard]] std::int64_t Now() const noexcept
    {
        return mNow;
    }

    /// A shifter starts. Returns the newest point of the grid its frames have to end on.
    std::int64_t Join() noexcept
    {
        if (mRunning++ == 0)
        {
            StartGrid(mNow);
        }

        return mNow - (mNow - mGrid) % mHop;
    }

    /// It has stopped.
    void Leave() noexcept
    {
        --mRunning;
    }

    /// The spectrum of the frame ending at `end`, a point of the grid no more than a few hops old.
    const Frame& Spectrum(std::int64_t end) noexcept
    {
        return Analysed(end);
    }

    /// The same frame with its partials, which are read against the frame a hop before.
    const Frame& Partials(std::int64_t end) noexcept
    {
        Frame& frame = Analysed(end);

        if (!frame.hasPeaks)
        {
            FindPeaks(frame, Analysed(end - mHop));
        }

        return frame;
    }

    /// A frame returned before and not yet replaced: the last one or two a running shifter used.
    [[nodiscard]] const Frame& Recent(std::int64_t end) const noexcept
    {
        return mFrames[SlotOf(end)];
    }

    /// For the inverse transforms, which are read before anything else is transformed.
    [[nodiscard]] RealFFT& Transform() noexcept
    {
        return *mFFT;
    }

    /// The analysis window over the last SynthesisSize() samples, where the shifter's window has to
    /// make up for it.
    [[nodiscard]] const float* WindowEnd() const noexcept
    {
        return mWindow.data() + (mAnalysis - mSynthesis);
    }

    [[nodiscard]] int Hop() const noexcept
    {
        return mHop;
    }

    [[nodiscard]] int SynthesisSize() const noexcept
    {
        return mSynthesis;
    }

    [[nodiscard]] int Size() const noexcept
    {
        return mSize;
    }

    [[nodiscard]] int Bins() const noexcept
    {
        return mBins;
    }

    /// Peaks are at least two bins apart.
    [[nodiscard]] std::size_t MaxPeaks() const noexcept
    {
        return static_cast<std::size_t>(mBins) / 2 + 8;
    }

    /// Frames analysed since Prepare(), for tests.
    [[nodiscard]] long long FrameCount() const noexcept
    {
        return mFrameCount;
    }

  private:
    static constexpr std::int64_t kNoFrame = std::numeric_limits<std::int64_t>::min();
    /// A shifter that starts late begins up to kOverlap + 1 hops back, and reads one more.
    static constexpr std::size_t kSharedFrames = 8;
    static_assert(kSharedFrames >= kOverlap + 3);

    void StartGrid(std::int64_t at) noexcept
    {
        mGrid = at;

        for (Frame& frame : mFrames)
        {
            frame.end = kNoFrame;
        }
    }

    [[nodiscard]] std::size_t SlotOf(std::int64_t end) const noexcept
    {
        // A power of two, so that this holds before the grid's start too.
        return static_cast<std::size_t>((end - mGrid) / mHop) & (mFrames.size() - 1);
    }

    Frame& Analysed(std::int64_t end) noexcept
    {
        Frame& frame = mFrames[SlotOf(end)];

        if (frame.end != end)
        {
            Analyse(frame, end);
        }

        return frame;
    }

    /// The spectra of the frame ending at `end`, and their sum. Both channels share the peaks and
    /// phases of the sum, so the image never smears; while they are the same, one channel's work
    /// serves both.
    void Analyse(Frame& frame, std::int64_t end) noexcept
    {
        frame.end = end;
        frame.same = mLastDiffer <= end - mAnalysis;
        frame.hasPeaks = false;
        ++mFrameCount;
        TransformInput(end, mRing[0].data(), frame.spectrum[0].data());
        const float* left = reinterpret_cast<const float*>(frame.spectrum[0].data());
        float* sum = reinterpret_cast<float*>(frame.sum.data());

        if (frame.same)
        {
            std::copy(left, left + 2 * mBins, sum);
            return;
        }

        TransformInput(end, mRing[1].data(), frame.spectrum[1].data());
        const float* right = reinterpret_cast<const float*>(frame.spectrum[1].data());

        for (int k = 0; k < 2 * mBins; ++k)
        {
            sum[k] = left[k] + right[k];
        }
    }

    /// The windowed input ending at `end`, turned so that time zero is the synthesis window's centre.
    /// The frame's unused middle stays zero.
    void TransformInput(std::int64_t end, const float* ring, Complex* spectrum) noexcept
    {
        const int centre = mAnalysis - mSynthesis / 2;
        const int ringSize = static_cast<int>(mRingMask) + 1;

        for (int i = 0; i < mAnalysis;)
        {
            const int at = static_cast<int>((end - mAnalysis + 1 + i) & mRingMask);
            const int to = i < centre ? mSize - centre + i : i - centre;
            const int run = std::min(ringSize - at, (i < centre ? centre : mAnalysis) - i);
            const float* in = ring + at;
            const float* window = mWindow.data() + i;
            float* out = mTime.data() + to;

            for (int j = 0; j < run; ++j)
            {
                out[j] = in[j] * window[j];
            }

            i += run;
        }

        mFFT->Forward(spectrum, mTime.data(), mTime.data() + mBins);
        // The packed Nyquist bin is not needed.
        spectrum[0] = Complex(spectrum[0].real(), 0.0f);
    }

    /// The frame's partials, each with the bins down to the quietest one between it and its neighbour.
    void FindPeaks(Frame& frame, const Frame& before) noexcept
    {
        const float* sum = reinterpret_cast<const float*>(frame.sum.data());
        float* power = mPower.data();

        for (int k = 0; k < mBins; ++k)
        {
            power[k] = sum[2 * k] * sum[2 * k] + sum[2 * k + 1] * sum[2 * k + 1];
        }

        const float floor = *std::max_element(power + 1, power + mBins) * 1.0e-10f + 1.0e-20f;
        std::size_t count = 0;

        for (int group = 2; group < mBins - 2; group += 4)
        {
            // The last group is short: bins near Nyquist, which the read past it must not reach.
            unsigned bits = 0;

            if (group + 6 <= mBins)
            {
                bits = chordkernels::FourPeaks(power, group, floor);
            }
            else
            {
                for (int i = 0; group + i < mBins - 2; ++i)
                {
                    bits |= chordkernels::IsPeak(power, group + i, floor) ? 1u << i : 0u;
                }
            }

            for (; bits != 0; bits &= bits - 1)
            {
                const int bin = group + std::countr_zero(bits);
                int low = 1;

                if (count > 0)
                {
                    Peak& last = frame.peaks[count - 1];
                    low = static_cast<int>(std::min_element(power + last.bin, power + bin) - power);
                    last.high = low;
                }

                const Complex a = frame.sum[static_cast<std::size_t>(bin)];
                const Complex b = before.sum[static_cast<std::size_t>(bin)];
                mReal[count] = a.real() * b.real() + a.imag() * b.imag();
                mAngle[count] = a.imag() * b.real() - a.real() * b.imag();
                frame.peaks[count] = {bin, low, mBins, 0.0, static_cast<double>(power[bin])};
                ++count;
            }
        }

        // In a batch, so that the compiler can vectorise the trigonometry.
        for (std::size_t i = 0; i < count; ++i)
        {
            mAngle[i] = std::atan2(mAngle[i], mReal[i]);
        }

        for (std::size_t i = 0; i < count; ++i)
        {
            const double expected = kTau * frame.peaks[i].bin * mHop / mSize;
            const double off = static_cast<double>(mAngle[i]) - expected;
            frame.peaks[i].advance = expected + (off - kTau * chordkernels::Nearest(off / kTau));
        }

        frame.count = count;
        frame.hasPeaks = true;
    }

    int mHop = 240;
    int mSynthesis = 960;
    int mAnalysis = 6144;
    int mSize = 8192;
    int mBins = 4096;
    std::unique_ptr<RealFFT> mFFT;
    std::vector<float> mWindow;

    std::vector<float> mRing[2];
    std::int64_t mRingMask = 0;
    std::int64_t mNow = -1;
    std::int64_t mLastDiffer = -1; ///< the newest sample at which the two channels differed

    std::int64_t mGrid = 0; ///< frames end here and every hop before and after
    int mRunning = 0;       ///< shifters running
    long long mFrameCount = 0;
    std::vector<Frame> mFrames;

    std::vector<float> mTime;
    std::vector<float> mPower;
    std::vector<float> mReal;
    std::vector<float> mAngle;
};
} // namespace guitarfx
