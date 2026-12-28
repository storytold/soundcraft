#pragma once

#include "dsp/ChordPath.h"
#include "dsp/FiniteCheck.h"
#include "dsp/PickAttackDetector.h"
#include "dsp/SpliceSearch.h"
#include "dsp/StereoInputHistory.h"
#include "dsp/WaveformHistory.h"

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <cstdint>

namespace guitarfx
{
/**
 * Live transpose for guitar and bass: the whole instrument tuned down (or up), with every note's
 * attack on time.
 *
 * It works on the waveform. The input goes into a delay line and a read tap moves through it at
 * the pitch ratio `r = 2^(st/12)`, so the tap's delay drifts: it grows while shifting down and
 * shrinks while shifting up, across a window between kFloorSeconds and the window length. At the
 * end of the window the tap has to jump, and the jump is where the quality is won or lost:
 *
 *  - Where to land. Every legal landing point is scored by how badly the waveform there matches
 *    what the tap is playing (normalised cross-correlation over kCorrelationSeconds, longer than
 *    a low E1's period), divided by how long the tap can then run before it must jump again. So
 *    a long run with a good match beats a short perfect one, and a sustained note jumps rarely;
 *    on a single note every candidate worth taking is a whole number of periods away, so the
 *    joint is clean. The search runs on a copy decimated to kAnalysisRateHz, spread over the
 *    kSearchLeadSeconds before the jump is due, and is refined at the full rate to a fraction of
 *    a sample: a period is rarely a whole number of samples.
 *  - How to cross. The two taps crossfade, and the poorer the match the longer the fade
 *    (kMatchedFadeSeconds at kGoodMatch, up to kUnmatchedFadeSeconds at kPoorMatch): a chord has
 *    no common period, and a long fade lets its mismatched partials drift across instead of
 *    stepping. The gains are normalised by the measured correlation, so the level holds whether
 *    the taps add as amplitudes (matched) or as powers (unrelated).
 *  - Attacks. A pick attack (PickAttackDetector) moves the tap to the newest audio at once, with
 *    a kAttackFadeSeconds fade, so attacks arrive a few milliseconds late wherever the tap had
 *    drifted. An attack may cut into a crossfade that is still running: the fade in progress is
 *    frozen and faded out as one signal; one already bringing a tap to the front just finishes
 *    over the attack fade. Every burst of a pick counts (kAttackRefractorySeconds), so a pick
 *    that follows a smaller burst is not left to arrive at the drifted delay. Shifting up, the
 *    tap eats input faster than it arrives and must jump back soon after an attack, so it lands
 *    an attack deep enough that the next jump can stay clear of the pick's first
 *    kAttackProtectSeconds, up to kAttackLatencyCapSeconds; the pick is then heard a little
 *    later rather than twice.
 *
 *  - Chords, optionally (SetChordPath). A chord has no common period, so past a few semitones its
 *    splices are heard as flutter whatever they land on. When a splice is due that matches worse
 *    than ChordPath::kHandOverMatch, and the sound is not a single note, a ChordShifter takes over
 *    from the tap and moves each partial on its own. The next pick, or a waveform that repeats
 *    again, brings the tap back, so attacks are the tap's either way. Off, nothing of it runs.
 *
 * The felt latency is set by the attacks. NominalLatencySamples(), the tap's mean delay, is the
 * figure to report to a host and to align a dry signal to.
 *
 * Usage, per sample: Write() the input, then Process() for the output. Write() every sample, even
 * while the output is not wanted: Engage() starts the tap on that history. Stereo shares one tap
 * and one control path (the channels' mean), so the image never smears. Nothing allocates after
 * Prepare(), and the output does not depend on the block size.
 *
 * docs/transpose-engine.md records the measurements behind the constants.
 */
class SpliceTransposer
{
  public:
    static constexpr double kFloorSeconds = 0.002;
    static constexpr double kDefaultWindowSeconds = 0.030;
    static constexpr double kMinWindowSeconds = 0.015;
    static constexpr double kMaxWindowSeconds = 0.060;
    static constexpr double kCorrelationSeconds = 0.025;
    static constexpr double kAnalysisRateHz = 24000.0;
    static constexpr double kSearchLeadSeconds = 0.003;
    static constexpr double kMatchedFadeSeconds = 0.030;
    static constexpr double kUnmatchedFadeSeconds = 0.120;
    static constexpr double kShortestFadeSeconds = 0.006;
    static constexpr double kGoodMatch = 0.95;
    static constexpr double kPoorMatch = 0.6;
    static constexpr double kAttackFadeSeconds = 0.002;
    static constexpr double kAttackSpanSeconds = 0.002;
    static constexpr double kAttackProtectSeconds = 0.006;
    static constexpr double kAttackLatencyCapSeconds = 0.016;
    /// The detector's refractory. Its own 35 ms reports one burst per note, so a pick's main burst
    /// after a smaller one (the pick brushing the string, a strum's next strings) was heard up to
    /// a drifted window late; every burst moves the tap.
    static constexpr double kAttackRefractorySeconds = 0.012;
    /// How long after an attack an upshift's jumps keep clear of it.
    static constexpr double kAttackWatchSeconds = 0.060;
    /// The longest jump on offer, as a share of the window: 0.82 of 30 ms holds a low E1 period.
    static constexpr double kLongestJumpShare = 0.82;
    static constexpr double kGlideSeconds = 0.004;

    /// `withChordPath` makes room for the chord path (about half a megabyte at 48 kHz); without it
    /// SetChordPath() does nothing. Engines of the same input can share the chord path's analysis:
    /// `shared` is prepared and reset before they are, and written before each sample's Write().
    void Prepare(double sampleRate, bool withChordPath = false, ChordAnalyser* shared = nullptr)
    {
        mSampleRate = sampleRate;
        mFloor = std::max(4.0, Seconds(kFloorSeconds));
        mLead = std::max(1.0, Seconds(kSearchLeadSeconds));
        mMatchedFade = Seconds(kMatchedFadeSeconds);
        mUnmatchedFade = Seconds(kUnmatchedFadeSeconds);
        mShortestFade = std::max(8.0, Seconds(kShortestFadeSeconds));
        mAttackFade = std::max(8.0, Seconds(kAttackFadeSeconds));
        mAttackSpan = std::max(2.0, Seconds(kAttackSpanSeconds));
        mAttackProtect = Seconds(kAttackProtectSeconds);
        mAttackLatencyCap = Seconds(kAttackLatencyCapSeconds);
        mAttackWatch = Seconds(kAttackWatchSeconds);
        mGlideCoefficient = 1.0 - std::exp(-1.0 / (kGlideSeconds * sampleRate));

        // The deepest read: a downshift tap still fading out past the end of the longest window,
        // plus the correlation window behind a candidate.
        const double reach = Seconds(kMaxWindowSeconds + kUnmatchedFadeSeconds + kCorrelationSeconds + 0.02) + 64.0;
        mInput.Prepare(static_cast<std::size_t>(reach));
        mMaxDelay = static_cast<double>(mInput.Capacity()) - Seconds(kCorrelationSeconds) - 16.0;
        mHistory.Prepare(sampleRate, mInput.Capacity(), kAnalysisRateHz, kCorrelationSeconds, kCorrelationSeconds);
        mDetector.Prepare(sampleRate, kAttackRefractorySeconds);

        if (withChordPath)
        {
            mChords.Prepare(sampleRate, kAttackRefractorySeconds, shared);
        }

        SetWindowSeconds(mWindowSeconds);
        Reset();
    }

    /// The window the tap drifts across: a longer one jumps less often and holds lower notes, at
    /// the cost of latency. A low E1's period (24 ms) needs about 30 ms.
    void SetWindowSeconds(double seconds) noexcept
    {
        mWindowSeconds = std::clamp(seconds, kMinWindowSeconds, kMaxWindowSeconds);
        mWindow = Seconds(mWindowSeconds);
        mSearch = {};
        UpdateGeometry();
    }

    /// Forgets the input history and puts the tap back to start.
    void Reset()
    {
        mInput.Reset();
        mHistory.Reset();
        mDetector.Reset();
        mSemitones = mTargetSemitones;
        mRate = std::exp2(mSemitones / 12.0);
        UpdateGeometry();
        mDelay = mFloor;
        mFading = false;
        mOutgoingPair = false;
        mSearch = {};
        mAttackPending = false;
        mSinceAttack = mAttackWatch + 1.0;
        mChords.Reset();
    }

    /// Whether chords the splices cannot follow are handed to the chord path, at shifts of
    /// 3 semitones or more. Off by default. Safe while playing: a chord being played on it is
    /// handed back to the tap.
    void SetChordPath(bool enabled) noexcept
    {
        mChords.SetEnabled(enabled);
    }

    /// The shift to move to. With `glide` it is followed smoothly (a pedal); without, it lands at
    /// once, which cannot click here: the tap only changes speed.
    void SetSemitones(double semitones, bool glide) noexcept
    {
        mTargetSemitones = semitones;
        mGlide = glide;
    }

    [[nodiscard]] int NominalLatencySamples() const noexcept
    {
        return static_cast<int>(std::lround(0.5 * (mFloor + mWindow)));
    }

    /// The delay of the tap being played, in samples, for tests and measurement.
    [[nodiscard]] double CurrentDelaySamples() const noexcept
    {
        return mDelay;
    }

    [[nodiscard]] long long SpliceCount() const noexcept
    {
        return mSplices;
    }

    [[nodiscard]] long long AttackSpliceCount() const noexcept
    {
        return mAttackSplices;
    }

    /// Times a chord was handed to the chord path, and samples it has been heard for.
    [[nodiscard]] long long ChordCount() const noexcept
    {
        return mChords.Entries();
    }

    [[nodiscard]] long long ChordSamples() const noexcept
    {
        return mChords.Samples();
    }

    /// Records one input sample. Call it for every sample, before Process().
    void Write(float left, float right) noexcept
    {
        // A NaN kept in the history would poison every correlation it falls in.
        left = IsFinite(left) ? left : 0.0f;
        right = IsFinite(right) ? right : 0.0f;

        mInput.Write(left, right);

        const float mono = 0.5f * (left + right);
        mHistory.Write(mono);

        const bool accent = mChords.Write(left, right, mono);

        if (mDetector.Process(mono) || accent)
        {
            mAttackPending = true;
            mSinceAttack = 0.0;
        }
        else
        {
            mSinceAttack += 1.0;
        }
    }

    /// Starts the tap on the history just written, taking over from the dry signal: at the floor
    /// to shift down, or where it best matches the input playing now to shift up.
    void Engage() noexcept
    {
        mSemitones = mTargetSemitones;
        mRate = std::exp2(mSemitones / 12.0);
        UpdateGeometry();
        mFading = false;
        mOutgoingPair = false;
        mSearch = {};
        mAttackPending = false;
        mChords.Stop();
        mDelay = mFloor;

        if (mRate > 1.0)
        {
            // Matched against the newest input the decimated copy covers: the dry signal the
            // crossfade into the shifted one starts from.
            const std::int64_t from = mHistory.NewestCoarse();
            const double fromDelay = static_cast<double>(mHistory.Newest() - from);
            double match = 0.0;
            const double jump =
                SpliceSearch::BestMatchJump(mHistory, from, fromDelay - mLandHigh, fromDelay - mLandLow, match);
            mDelay = std::clamp(fromDelay - jump, 2.0, mMaxDelay);
        }
    }

    /// Starts the tap `delaySamples` behind the newest input instead, held inside the range a
    /// splice could land in: for a voice that has waited to learn its shift, so a note that began
    /// that long ago is still heard from its pick. The tap catches up as it splices, and the next
    /// attack moves it to the newest audio as usual.
    void EngageAt(double delaySamples) noexcept
    {
        mSemitones = mTargetSemitones;
        mRate = std::exp2(mSemitones / 12.0);
        UpdateGeometry();
        mFading = false;
        mOutgoingPair = false;
        mSearch = {};
        mAttackPending = false;
        mChords.Stop();

        const double lowest = mRate > 1.0 ? mLandLow : mFloor;
        const double delay = IsFinite(delaySamples) ? delaySamples : lowest;
        mDelay = std::clamp(delay, lowest, std::max(lowest, mLandHigh));
    }

    /// One sample of shifted output, from the input written so far.
    void Process(float& outLeft, float& outRight) noexcept
    {
        AdvanceShift();

        if (mAttackPending)
        {
            mAttackPending = false;
            StartAttackSplice();
        }

        if (mChords.IsEnabled() || mChords.IsRunning())
        {
            FollowChords();
        }

        if (!mFading && !mChords.IsHeard())
        {
            PlanDriftSplice();
        }

        if (mSearch.IsActive())
        {
            mSearch.Step(mHistory, mRate, mRate < 1.0 ? mWindow : mGuard);
        }

        if (!mFading && mSearch.IsReady() && DriftSpliceDue())
        {
            StartDriftSplice();
        }

        float left = 0.0f;
        float right = 0.0f;
        mInput.Read(mDelay, left, right);

        if (mFading)
        {
            float oldLeft = 0.0f;
            float oldRight = 0.0f;
            mInput.Read(mOutgoing, oldLeft, oldRight);

            if (mOutgoingPair)
            {
                float pairLeft = 0.0f;
                float pairRight = 0.0f;
                mInput.Read(mOutgoingSecond, pairLeft, pairRight);
                oldLeft = oldLeft * mOutgoingGain + pairLeft * mOutgoingSecondGain;
                oldRight = oldRight * mOutgoingGain + pairRight * mOutgoingSecondGain;
            }

            float gainIn = 0.0f;
            float gainOut = 0.0f;
            FadeGains(gainIn, gainOut);
            left = left * gainIn + oldLeft * gainOut;
            right = right * gainIn + oldRight * gainOut;

            const double drift = 1.0 - mRate;
            mOutgoing = std::clamp(mOutgoing + drift, 2.0, mMaxDelay);
            mOutgoingSecond = std::clamp(mOutgoingSecond + drift, 2.0, mMaxDelay);

            if (++mFadePosition >= mFadeLength)
            {
                mFading = false;
                mOutgoingPair = false;
            }
        }

        mDelay = std::clamp(mDelay + 1.0 - mRate, 2.0, mMaxDelay);

        if (mChords.IsRunning())
        {
            mChords.Process(mRate, left, right);
        }

        outLeft = left;
        outRight = right;
    }

    /// The input from `delaySamples` ago: a dry path aligned with the nominal latency.
    void ReadDelayed(int delaySamples, float& left, float& right) const noexcept
    {
        mInput.ReadDelayed(delaySamples, left, right);
    }

  private:
    static constexpr double kPi = 3.14159265358979323846;
    static constexpr double kMargin = 8.0;

    [[nodiscard]] double Seconds(double seconds) const noexcept
    {
        return std::round(seconds * mSampleRate);
    }

    /// Where splices may land and when they are due, for the current shift and window.
    ///
    /// A splice is clean only when its jump is a whole number of the note's periods, so what
    /// matters is the range of jumps on offer: its longest has to hold the lowest period wanted
    /// (kLongestJumpShare of the window), and it has to span an octave, so every shorter period
    /// has a multiple inside it. A downshift tap drifts deeper and jumps forward from the end of
    /// the window to anywhere from the floor up, which gives that for free. An upshift tap gains
    /// on the input, jumps back from a guard near the front, and keeps losing ground while it
    /// fades: the fade, and the search lead before it, spend window at the drift rate. So the
    /// guard is fixed by the longest jump, the longest fade is what the guard leaves the tap
    /// being faded out, and the shortest fade and the lead shrink as the shift grows until the
    /// range still spans its octave.
    void UpdateGeometry() noexcept
    {
        const double drift = std::abs(1.0 - mRate);
        mFadeCeiling = mUnmatchedFade;
        mShortestFadeNow = mShortestFade;
        mLeadNow = mLead;

        if (mRate > 1.0)
        {
            mGuard = std::max(mWindow * (1.0 - kLongestJumpShare), mFloor + kMargin);
            mFadeCeiling = std::clamp((mGuard - 4.0) / drift, 8.0, mUnmatchedFade);
            const double cost = drift * (mShortestFade + mLead);
            const double allowed = 0.5 * (mWindow - mGuard) - kMargin;

            if (cost > allowed)
            {
                const double scale = std::max(0.0, allowed) / cost;
                mShortestFadeNow = std::max(8.0, mShortestFade * scale);
                mLeadNow = std::max(1.0, mLead * scale);
            }

            mShortestFadeNow = std::min(mShortestFadeNow, mFadeCeiling);
            mLandLow = std::min(mGuard + drift * (mShortestFadeNow + mLeadNow) + kMargin, mWindow - kMargin);
            mLandHigh = mWindow;
            // Landing an attack at D, the tap reaches the guard (D - guard) / drift later and then
            // jumps at least mLandLow deep; for that to come after the pick's first
            // mAttackProtect, D >= guard + drift * (mAttackProtect + mLandLow), with some margin.
            const double clear = mGuard + drift * (mAttackProtect + mLandLow + 4.0 * kMargin) + kMargin;
            const double nearest = mGuard + drift * (mAttackFade + mLeadNow) + kMargin;
            mAttackLandLow = std::min(std::max(nearest, std::min(clear, mAttackLatencyCap)), mWindow - mAttackSpan);
        }
        else
        {
            mGuard = mFloor;
            mLandLow = mFloor;
            mLandHigh = std::max(mFloor + kMargin, mWindow - drift * (mShortestFade + mLeadNow) - kMargin);
            mAttackLandLow = mFloor;
        }
    }

    void AdvanceShift() noexcept
    {
        if (mSemitones == mTargetSemitones)
        {
            return;
        }

        if (!mGlide || std::abs(mTargetSemitones - mSemitones) < 1.0e-4)
        {
            mSemitones = mTargetSemitones;
        }
        else
        {
            mSemitones += (mTargetSemitones - mSemitones) * mGlideCoefficient;
        }

        const double previous = mRate;
        mRate = std::exp2(mSemitones / 12.0);
        UpdateGeometry();

        mChords.FollowRatio(mRate);

        // A plan made for the old drift lands a few samples off after a small change, inside the
        // margins; a change of direction or a large step would land it outside the window.
        const auto direction = [](double rate) { return rate > 1.0 ? 1 : (rate < 1.0 ? -1 : 0); };

        if ((mSearch.IsActive() || mSearch.IsReady()) &&
            (direction(mRate) != direction(previous) || std::abs(mRate - mSearch.PlannedRate()) > 0.1))
        {
            mSearch = {};
        }
    }

    [[nodiscard]] bool DriftSpliceDue() const noexcept
    {
        return mRate < 1.0 ? mDelay >= mWindow : (mRate > 1.0 && mDelay <= mGuard);
    }

    /// Starts the search for the next drift splice a lead before it is due, with the candidates
    /// placed where they will be when it lands.
    void PlanDriftSplice() noexcept
    {
        if (mSearch.IsActive() || mSearch.IsReady() || mRate == 1.0)
        {
            return;
        }

        const double leadDrift = std::abs(1.0 - mRate) * mLeadNow;
        const bool due = mRate < 1.0 ? mDelay >= mWindow - leadDrift : mDelay <= mGuard + leadDrift;

        if (!due)
        {
            return;
        }

        const double atSplice =
            mRate < 1.0 ? std::max(mDelay + leadDrift, mWindow) : std::min(mDelay - leadDrift, mGuard);
        double landHigh = mLandHigh;

        if (mRate > 1.0 && mSinceAttack < mAttackWatch)
        {
            // Not back into the pick just played: when the splice lands, content older than the
            // attack's first mAttackProtect lies deeper than this.
            const double untilSplice = (mDelay - atSplice) / (mRate - 1.0);
            const double clear = mSinceAttack + untilSplice - mAttackProtect;

            if (clear >= mLandLow)
            {
                landHigh = std::min(landHigh, clear);
            }
        }

        mSearch.Begin(mHistory, TapPosition(), atSplice - landHigh, atSplice - mLandLow, static_cast<int>(mLeadNow),
                      atSplice, mRate);
    }

    void StartDriftSplice() noexcept
    {
        const double destination = mDelay - mSearch.Jump();
        const double match = mSearch.Match();
        mSearch.Take();

        if (mChords.TakeOver(mHistory, match, mSinceAttack, mRate, mFadeCeiling))
        {
            return;
        }

        if (destination < 2.0 || destination > mMaxDelay)
        {
            return;
        }

        // The destination tap's fade has to finish before its own next search is due.
        const double drift = std::abs(1.0 - mRate);
        const double room = mRate < 1.0 ? (mWindow - drift * mLeadNow - kMargin - destination) / drift
                                        : (destination - mGuard - drift * mLeadNow - kMargin) / drift;
        const double t = std::clamp((kGoodMatch - match) / (kGoodMatch - kPoorMatch), 0.0, 1.0);
        const double wanted = mMatchedFade + t * (mUnmatchedFade - mMatchedFade);
        const double length = std::max(8.0, std::min({wanted, std::max(room, mShortestFadeNow), mFadeCeiling}));
        BeginFade(destination, length, match, false);
        ++mSplices;
    }

    /// A pick attack: the tap goes to the front of the window at once, if it has drifted far
    /// enough from it to make the jump worth it. Shifting up, the landing is where the jump that
    /// follows can stay clear of the pick, and a tap closer to the input than that is moved back
    /// to it, so the attack comes a little later rather than twice.
    void StartAttackSplice() noexcept
    {
        const double landLow = mAttackLandLow;
        const double landHigh = landLow + mAttackSpan;

        if (!mChords.IsHeard())
        {
            mChords.Stop();
        }
        else if (LeaveChords(landLow, landHigh, Seconds(ChordPath::kAttackFadeSeconds)))
        {
            ++mAttackSplices;
            return;
        }

        const bool nearEnough = mRate > 1.0 ? (mDelay >= landLow - mAttackSpan && mDelay <= landHigh + mAttackSpan)
                                            : mDelay <= landHigh + mAttackSpan;

        if (nearEnough && mFading && !mOutgoingPair)
        {
            // A drift splice has just moved the tap to the front but is still fading it in, up to
            // a poor match's 50 ms: the pick would be heard at the fade's low gain. Finish the
            // fade at an attack's pace instead.
            FinishFadeForAttack();
            return;
        }

        if (nearEnough || (mFading && mOutgoingPair))
        {
            return;
        }

        mSearch = {};
        double match = 0.0;
        const double jump =
            SpliceSearch::BestMatchJump(mHistory, TapPosition(), mDelay - landHigh, mDelay - landLow, match);
        BeginFade(mDelay - jump, mAttackFade, match, true);
        ++mAttackSplices;
    }

    /// Brings in the tap a fade is moving to over an attack fade: the fade in progress is frozen
    /// and faded out as one signal, and the tap itself carries on where it is.
    void FinishFadeForAttack() noexcept
    {
        float gainIn = 0.0f;
        float gainOut = 0.0f;
        FadeGains(gainIn, gainOut);
        // The frozen pair is the tap itself at gainIn plus the old tap at gainOut: its
        // correlation with the tap, for the new fade's gains.
        const double in = gainIn;
        const double out = gainOut;
        const double pair = std::sqrt(std::max(in * in + out * out + 2.0 * in * out * mFadeCorrelation, 1.0e-9));
        BeginFade(mDelay, mAttackFade, (in + out * mFadeCorrelation) / pair, true);
    }

    /// Crossfades from what is playing now to a tap at `destination`. With `interrupt`, a fade
    /// already running is frozen at its current gains and faded out as one signal.
    void BeginFade(double destination, double length, double match, bool interrupt) noexcept
    {
        if (mFading && interrupt)
        {
            float gainIn = 0.0f;
            float gainOut = 0.0f;
            FadeGains(gainIn, gainOut);
            mOutgoingSecond = mOutgoing;
            mOutgoingSecondGain = gainOut;
            mOutgoing = mDelay;
            mOutgoingGain = gainIn;
            mOutgoingPair = true;
        }
        else
        {
            mOutgoing = mDelay;
            mOutgoingGain = 1.0f;
            mOutgoingPair = false;
        }

        mDelay = std::clamp(destination, 2.0, mMaxDelay);
        mFading = true;
        mFadePosition = 0;
        mFadeLength = std::max(1, static_cast<int>(length));
        mFadeCorrelation = std::clamp(match, 0.0, 1.0);
    }

    /// A raised-cosine crossfade whose gains are normalised for the two signals' correlation:
    /// matched signals add as amplitudes, unrelated ones as powers.
    void FadeGains(float& gainIn, float& gainOut) const noexcept
    {
        const double t = (static_cast<double>(mFadePosition) + 0.5) / static_cast<double>(mFadeLength);
        const double in = 0.5 - 0.5 * std::cos(kPi * std::min(1.0, t));
        const double out = 1.0 - in;
        const double power = in * in + out * out + 2.0 * in * out * mFadeCorrelation;
        const double scale = 1.0 / std::sqrt(std::max(power, 1.0e-9));
        gainIn = static_cast<float>(in * scale);
        gainOut = static_cast<float>(out * scale);
    }

    /// The tap's read position, in whole samples of input.
    [[nodiscard]] std::int64_t TapPosition() const noexcept
    {
        return static_cast<std::int64_t>(std::floor(static_cast<double>(mHistory.Newest()) - mDelay));
    }

    /// Each sample while the chord path is on or still running: starts it ahead of a splice that may
    /// need it, and hands back when it is no longer wanted.
    void FollowChords() noexcept
    {
        if (!mChords.IsWantedFor(mTargetSemitones))
        {
            if (!mChords.IsHeard())
            {
                mChords.Stop();
            }
            else if (!mChords.IsLeaving())
            {
                LeaveChords(mLandLow, std::max(mLandLow, mLandHigh), mChords.Fade(mFadeCeiling));
            }
        }
        else if (mChords.IsReturnDue(mHistory))
        {
            ReturnFromChords();
        }
        else if (!mChords.IsRunning() && mRate != 1.0)
        {
            // The tap's next jump is due at a time known from here.
            const double due = mRate < 1.0 ? (mWindow - mDelay) / (1.0 - mRate) : (mDelay - mGuard) / (mRate - 1.0);
            mChords.LookAhead(mHistory, mDelay, mRate, due, mSinceAttack);
        }
    }

    /// Fades the chord path out over `fade` samples. Heard alone, the tap is moved first, to where in
    /// [low, high] it is most nearly in phase with it, and this returns true; still fading in, the tap
    /// it took over from is still playing and stays where it is.
    bool LeaveChords(double low, double high, double fade) noexcept
    {
        const bool alone = mChords.IsHeardAlone();
        mChords.FadeOut(fade);

        if (!alone)
        {
            return false;
        }

        double coherence = 0.0;
        const double delay = mChords.Shifter().Align(mRate, low, high, coherence);
        MoveTapForReturn(delay, coherence);
        return true;
    }

    void MoveTapForReturn(double delay, double coherence) noexcept
    {
        mDelay = std::clamp(delay, 2.0, mMaxDelay);
        mFading = false;
        mOutgoingPair = false;
        mSearch = {};
        mChords.SetCorrelation(coherence);
    }

    /// Hands back without a pick, if the tap can be put nearly in phase with what is playing.
    void ReturnFromChords() noexcept
    {
        const double fade = mChords.Fade(mFadeCeiling);
        const double low = mLandLow + (mRate > 1.0 ? (mRate - 1.0) * fade : 0.0);
        double coherence = 0.0;
        const double delay = mChords.Shifter().Align(mRate, low, std::max(low, mLandHigh), coherence);

        if (coherence >= ChordPath::kReturnCoherence)
        {
            MoveTapForReturn(delay, coherence);
            mChords.FadeOut(fade);
        }
    }

    double mSampleRate = 48000.0;
    double mFloor = 96.0;
    double mWindowSeconds = kDefaultWindowSeconds;
    double mWindow = 1440.0;
    double mLead = 144.0;
    double mLeadNow = 144.0;
    double mMatchedFade = 1440.0;
    double mUnmatchedFade = 5760.0;
    double mShortestFade = 288.0;
    double mShortestFadeNow = 288.0;
    double mFadeCeiling = 5760.0;
    double mAttackFade = 96.0;
    double mAttackSpan = 96.0;
    double mAttackProtect = 288.0;
    double mAttackLatencyCap = 768.0;
    double mAttackWatch = 2880.0;
    double mGuard = 96.0;
    double mLandLow = 96.0;
    double mLandHigh = 1440.0;
    double mAttackLandLow = 96.0;
    double mGlideCoefficient = 0.005;
    double mMaxDelay = 8192.0;

    StereoInputHistory mInput;
    WaveformHistory mHistory;
    PickAttackDetector mDetector;

    double mTargetSemitones = 0.0;
    double mSemitones = 0.0;
    double mRate = 1.0;
    bool mGlide = false;

    double mDelay = 96.0;
    bool mFading = false;
    int mFadePosition = 0;
    int mFadeLength = 1;
    double mFadeCorrelation = 1.0;
    double mOutgoing = 96.0;
    float mOutgoingGain = 1.0f;
    bool mOutgoingPair = false;
    double mOutgoingSecond = 96.0;
    float mOutgoingSecondGain = 0.0f;

    SpliceSearch mSearch;
    bool mAttackPending = false;
    double mSinceAttack = 0.0;
    long long mSplices = 0;
    long long mAttackSplices = 0;

    ChordPath mChords;
};
} // namespace guitarfx
