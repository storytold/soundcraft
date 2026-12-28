#pragma once

#include "dsp/ChordShifter.h"
#include "dsp/PickAttackDetector.h"
#include "dsp/SpliceSearch.h"
#include "dsp/WaveformHistory.h"

#include <algorithm>
#include <cmath>
#include <cstdint>

namespace guitarfx
{
/**
 * SpliceTransposer's second voice, for held chords: a ChordShifter, its crossfade with the tap's
 * output, and a detector for accents too soft to matter to the tap but dulled by the shifter.
 *
 * It decides from the input and the splice's match when to take a chord over, and when it could be
 * handed back; SpliceTransposer asks at the right times and moves its tap. See SetChordPath() there.
 */
class ChordPath
{
  public:
    /// For shifts of 3 semitones and up: at 2 the splices are as clean. Halfway between, with a little
    /// give once running, so that a voice drifting about its interval does not switch back and forth.
    static constexpr double kSemitones = 2.5;
    static constexpr double kSemitonesRunning = 2.25;
    /// A tap whose ratio moves by more than this before a chord is taken over is not where the
    /// shifter was started to meet it: 3 cents or so, more than any slow drift.
    static constexpr double kRatioTolerance = 0.002;
    /// A splice matching worse than this hands over, once the pick is this long past.
    static constexpr double kHandOverMatch = 0.94;
    static constexpr double kAfterAttackDownSeconds = 0.040;
    static constexpr double kAfterAttackUpSeconds = 0.060;
    /// A sound that repeats at least this well is a single note or a power chord, left to the tap.
    /// The early value decides whether to start the shifter running, before the splice is due.
    static constexpr double kRepeat = 0.88;
    static constexpr double kEarlyRepeat = 0.93;
    /// The repeats looked for, back from a point kRepeatReachSeconds ago. The longest holds a low E1's
    /// period; a period shorter than the shortest is found by a multiple of it.
    static constexpr double kRepeatReachSeconds = 0.030;
    static constexpr double kLongestRepeatSeconds = 0.0246;
    static constexpr double kShortestRepeatSeconds = 0.010;
    static constexpr double kFadeSeconds = 0.012;
    static constexpr double kAttackFadeSeconds = 0.002;
    /// Handing back without a pick takes two checks running that repeat this well, and a tap
    /// position this nearly in phase with what is playing.
    static constexpr double kReturnRepeat = 0.97;
    static constexpr double kReturnCoherence = 0.90;
    static constexpr double kFirstCheckSeconds = 0.030;
    static constexpr double kCheckSeconds = 0.015;
    static constexpr double kAccentOverFloor = 4.0;
    static constexpr double kAccentOverCeiling = 1.6;

    void Prepare(double sampleRate, double accentRefractorySeconds, ChordAnalyser* shared = nullptr)
    {
        mShifter.Prepare(sampleRate, shared);
        mAccents.Prepare(sampleRate, accentRefractorySeconds, kAccentOverFloor, kAccentOverCeiling);
        mSampleRate = sampleRate;
    }

    void Reset() noexcept
    {
        Stop();
        mAccents.Reset();

        if (mShifter.IsPrepared())
        {
            mShifter.Reset();
        }
    }

    void SetEnabled(bool enabled) noexcept
    {
        if (enabled && !mEnabled)
        {
            mAccents.Reset();
        }

        mEnabled = enabled && mShifter.IsPrepared();
    }

    [[nodiscard]] bool IsEnabled() const noexcept
    {
        return mEnabled;
    }

    /// Records one input sample. True on an accent that should bring back the tap from a chord.
    bool Write(float left, float right, float mono) noexcept
    {
        if (!mShifter.IsPrepared())
        {
            return false;
        }

        // Enabled or not: a chord is taken up from this history.
        mShifter.Write(left, right);
        return mEnabled && mAccents.Process(mono) && IsHeard() && !IsLeaving();
    }

    [[nodiscard]] const ChordShifter& Shifter() const noexcept
    {
        return mShifter;
    }

    [[nodiscard]] bool IsWantedFor(double semitones) const noexcept
    {
        return mEnabled && std::abs(semitones) >= (IsRunning() ? kSemitonesRunning : kSemitones);
    }

    /// The crossfade's length, no longer than the tap being left has room for.
    [[nodiscard]] double Fade(double ceiling) const noexcept
    {
        return std::max(8.0, std::min(Seconds(kFadeSeconds), ceiling));
    }

    /// Ahead of the tap's next splice, `due` samples away: once a lead before it, and once more at half
    /// that, looks whether the sound is a chord, and if it is starts the shifter silently. The tap is
    /// `tapDelay` behind the input, moving at `ratio`.
    void LookAhead(const WaveformHistory& input, double tapDelay, double ratio, double due, double sinceAttack) noexcept
    {
        const double lead = mShifter.LeadSamples();

        if (mLooks > 1 || due < 0.0 || due > (mLooks > 0 ? 0.5 : 1.0) * lead || sinceAttack + due < AfterAttack(ratio))
        {
            return;
        }

        mLooks = due > 0.5 * lead ? 1 : 2;

        if (RepeatOf(input) < kEarlyRepeat)
        {
            mShifter.Arm(tapDelay, ratio, due);
            mArmedRatio = ratio;
        }
    }

    /// The shift has moved: a shifter started for the line the tap was on is of no use.
    void FollowRatio(double ratio) noexcept
    {
        if (IsArmed() && std::abs(ratio - mArmedRatio) > kRatioTolerance)
        {
            Stop();
        }
    }

    /// At a splice whose waveforms match this well: takes over instead and returns true, or stops.
    [[nodiscard]] bool TakeOver(const WaveformHistory& input, double match, double sinceAttack, double ratio,
                                double fadeCeiling) noexcept
    {
        mLooks = 0;

        if (!mShifter.IsArmed())
        {
            return false;
        }

        if (!mShifter.IsReady() || match >= kHandOverMatch || sinceAttack < AfterAttack(ratio) ||
            RepeatOf(input) >= kRepeat)
        {
            Stop();
            return false;
        }

        // The shifter's partials started in phase with the tap, so the two add as one signal.
        mShifter.Engage();
        mShare = 0.0;
        mShareStep = 1.0 / Fade(fadeCeiling);
        mCorrelation = 1.0;
        mGoodChecks = 0;
        mNextCheck = Seconds(kFirstCheckSeconds);
        ++mEntries;
        return true;
    }

    /// Whether the waveform repeats well enough for clean splices again: a chord that has died down to
    /// one string. Call it for every sample while enabled.
    [[nodiscard]] bool IsReturnDue(const WaveformHistory& input) noexcept
    {
        if (!IsHeardAlone() || IsLeaving() || --mNextCheck > 0.0)
        {
            return false;
        }

        mNextCheck = Seconds(kCheckSeconds);
        mGoodChecks = RepeatOf(input) >= kReturnRepeat ? mGoodChecks + 1 : 0;
        return mGoodChecks >= 2;
    }

    [[nodiscard]] bool IsRunning() const noexcept
    {
        return mShifter.IsRunning();
    }

    [[nodiscard]] bool IsArmed() const noexcept
    {
        return mShifter.IsArmed();
    }

    /// Being heard, if only while fading.
    [[nodiscard]] bool IsHeard() const noexcept
    {
        return mShifter.IsHeard();
    }

    /// Being heard with nothing of the tap in it.
    [[nodiscard]] bool IsHeardAlone() const noexcept
    {
        return IsHeard() && mShare >= 1.0;
    }

    [[nodiscard]] bool IsLeaving() const noexcept
    {
        return mShareStep < 0.0;
    }

    void Stop() noexcept
    {
        mShifter.Stop();
        mShare = 0.0;
        mShareStep = 0.0;
        mLooks = 0;
    }

    /// Fades out over `fade` samples, then stops.
    void FadeOut(double fade) noexcept
    {
        mShareStep = -1.0 / std::max(8.0, fade);
    }

    /// How alike the tap now playing and the shifter's output are, for the crossfade's gains.
    void SetCorrelation(double correlation) noexcept
    {
        mCorrelation = correlation;
    }

    /// Runs the shifter for one sample and crossfades it into the tap's output.
    void Process(double ratio, float& left, float& right) noexcept
    {
        float chordLeft = 0.0f;
        float chordRight = 0.0f;
        mShifter.Process(ratio, chordLeft, chordRight);

        if (!IsHeard())
        {
            return;
        }

        mShare = std::clamp(mShare + mShareStep, 0.0, 1.0);
        const double in = 0.5 - 0.5 * std::cos(3.14159265358979323846 * mShare);
        const double out = 1.0 - in;
        const double power = in * in + out * out + 2.0 * in * out * mCorrelation;
        const double scale = 1.0 / std::sqrt(std::max(power, 1.0e-9));
        const auto gainIn = static_cast<float>(in * scale);
        const auto gainOut = static_cast<float>(out * scale);
        left = gainOut * left + gainIn * chordLeft;
        right = gainOut * right + gainIn * chordRight;
        ++mSamples;

        if (mShare <= 0.0 && IsLeaving())
        {
            Stop();
        }
    }

    /// Chords taken up since Prepare(), and samples they were heard for.
    [[nodiscard]] long long Entries() const noexcept
    {
        return mEntries;
    }

    [[nodiscard]] long long Samples() const noexcept
    {
        return mSamples;
    }

  private:
    [[nodiscard]] double Seconds(double seconds) const noexcept
    {
        return std::round(seconds * mSampleRate);
    }

    /// How long after a pick a chord may be taken over, in samples.
    [[nodiscard]] double AfterAttack(double ratio) const noexcept
    {
        return Seconds(ratio > 1.0 ? kAfterAttackUpSeconds : kAfterAttackDownSeconds);
    }

    /// How well the newest 25 ms repeat a period or more earlier: near 1 for one note or a power chord.
    [[nodiscard]] double RepeatOf(const WaveformHistory& input) const noexcept
    {
        const double reach = Seconds(kRepeatReachSeconds);
        double match = 0.0;
        SpliceSearch::BestMatchJump(input, input.NewestCoarse() - static_cast<std::int64_t>(reach),
                                    reach - Seconds(kLongestRepeatSeconds), reach - Seconds(kShortestRepeatSeconds),
                                    match);
        return match;
    }

    ChordShifter mShifter;
    PickAttackDetector mAccents;
    double mSampleRate = 48000.0;
    bool mEnabled = false;
    /// Looks taken at the next splice.
    int mLooks = 0;
    double mArmedRatio = 1.0;
    /// The shifter's part of the output, 0 to 1, and its change per sample.
    double mShare = 0.0;
    double mShareStep = 0.0;
    double mCorrelation = 1.0;
    double mNextCheck = 0.0;
    int mGoodChecks = 0;
    long long mEntries = 0;
    long long mSamples = 0;
};
} // namespace guitarfx
