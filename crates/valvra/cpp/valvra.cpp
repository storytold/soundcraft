// Valvra's processor for Orion-Studio: what src/plugin/PluginProcessor.cpp of Valvra does around its models, without JUCE,
// behind a C interface. Licence: GPL-3.0, as Valvra.
//
// Differences: the look-ahead limiter, the expansion rack and the oversampling only delay the sound while they are in use (a
// preamp has no delay to spare), the neural layer, the dither and the A/B slots are left out, the seed is given, a circuit is
// built away from the audio thread, a track that is silent stays silent, and the level can be kept the same whatever the circuit and the drive.

#include "TubeAmpChain.h"
#include "ExpansionRack.h"
#include "PolyphaseOversampler.h"
#include "TruePeakLimiter.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <memory>
#include <mutex>
#include <new>
#if defined(__SSE2__) || defined(_M_X64)
#include <immintrin.h>
#endif

using namespace valvra;

namespace {

// The order of the parameters in crates/dsp/src/plugins/valvra.rs.
enum Param : int {
    kMode, kDrive, kInputDb, kOutputDb, kMix, kLevelMatch, kAnalyzedDb, kProfile, kRealism, kQuality, kSpread, kCvMode,
    kMains, kCvBias, kExpansion, kExpansionAmount, kExpansionMix, kStages, kInputTrafo, kOutputTrafo, kLimiter, kCeilingDb,
    kLookaheadMs, kRouting, kDelta, kSeed,
    kStage0, // tube, topology, drive, bias: four for each of four stages
    kCount = kStage0 + 16
};

struct Profile { float driveMin, driveMax, feedback, loading, da, crosstalkDb, noiseDb, realism; };

// The fitted profiles of Valvra: V72, console output, Culture Vulture, RNDI, HiFi 300B.
constexpr std::array<Profile, 5> kProfiles { {
    { 0.58f, 1.42f, 0.115f, 0.52f, 0.060f, -71.0f, -79.0f, 0.36f },
    { 1.15f, 2.55f, 0.105f, 0.58f, 0.045f, -69.0f, -77.0f, 0.31f },
    { 1.95f, 2.95f, 0.035f, 0.73f, 0.090f, -65.0f, -71.0f, 0.46f },
    { 1.55f, 2.75f, 0.022f, 0.44f, 0.028f, -75.0f, -81.0f, 0.26f },
    { 1.75f, 2.95f, 0.145f, 0.33f, 0.022f, -77.0f, -83.0f, 0.22f },
} };
constexpr std::array<float, 5> kDriveScale { 1.0f, 1.6f, 1.9f, 1.8f, 1.3f };
constexpr std::array<float, 5> kModeTrimDb { 0.0f, 6.0f, 12.0f, 9.0f, 6.0f };

float gainOf(float db) noexcept { return std::pow(10.0f, db * 0.05f); }
float dbOf(double v) noexcept { return static_cast<float>(20.0 * std::log10(std::max(v, 1.0e-9))); }

float mapRealism(float v) noexcept
{
    const float x = std::clamp(v, 0.0f, 1.0f);
    if (x <= 0.30f) { const float t = x / 0.30f; return 0.20f * t * t; }
    if (x <= 0.65f) return 0.20f + 0.55f * std::pow((x - 0.30f) / 0.35f, 0.85f);
    return 0.75f + 0.25f * std::pow((x - 0.65f) / 0.35f, 1.35f);
}

float softSafetyClip(float x) noexcept
{
    const float a = std::abs(x);
    return a <= 1.0f ? x : std::copysign(1.0f + std::tanh(a - 1.0f), x);
}

dsp::TransformerStageConfig transformer(int choice, const dsp::TransformerStageConfig& calibrated)
{
    auto cfg = choice == 3 ? dsp::transformer_presets::UTC_A12()
             : choice == 4 ? dsp::transformer_presets::JensenJT11()
             : choice == 5 ? dsp::transformer_presets::Lundahl()
             :               dsp::transformer_presets::Marinair();
    // The iron changes, not how hard this place in the chain drives it.
    cfg.drive = calibrated.drive;
    cfg.H_scale = calibrated.H_scale;
    cfg.outputGain = calibrated.outputGain;
    cfg.H_dc = calibrated.H_dc;
    return cfg;
}

const dsp::DempwolfParams* tubeOf(int choice) noexcept
{
    using namespace dsp::params;
    switch (choice)
    {
        case 1: return &kRSD_1;
        case 2: return &kRSD_2;
        case 3: return &kEHX_1;
        case 4: return &kECC82_Koren;
        case 5: return &k6SN7;
        case 6: return &k300B;
        case 7: return &kEF86_TriodeStrapped;
        case 8: return &kEL34_TriodeStrapped;
        case 9: return &k6L6GC_TriodeStrapped;
        default: return nullptr;
    }
}

// Numbers too small to hear count as zero while it plays: they would cost far more than others.
struct NoDenormals
{
#if defined(__SSE2__) || defined(_M_X64)
    unsigned int was { _mm_getcsr() };
    NoDenormals() noexcept { _mm_setcsr(was | 0x8040u); }
    ~NoDenormals() { _mm_setcsr(was); }
#elif defined(__aarch64__) && !defined(_MSC_VER)
    uint64_t was { 0 };
    NoDenormals() noexcept { __asm__ volatile("mrs %0, fpcr" : "=r"(was)); __asm__ volatile("msr fpcr, %0" ::"r"(was | (1ULL << 24))); }
    ~NoDenormals() { __asm__ volatile("msr fpcr, %0" ::"r"(was)); }
#else
    NoDenormals() noexcept {}
    ~NoDenormals() {}
#endif
    NoDenormals(const NoDenormals&) = delete;
    NoDenormals& operator=(const NoDenormals&) = delete;
};

struct Ramp
{
    float now { 0.0f }, to { 0.0f }, step { 0.0f };
    int left { 0 }, length { 1 };
    void time(double sr, double seconds) noexcept { length = std::max(1, static_cast<int>(sr * seconds)); }
    void snap(float v) noexcept { now = to = v; left = 0; }
    void set(float v) noexcept
    {
        if (v == to) return;
        to = v;
        left = length;
        step = (to - now) / static_cast<float>(length);
    }
    float next() noexcept
    {
        if (left > 0) { now += step; if (--left == 0) now = to; }
        return now;
    }
};

struct Delay
{
    std::array<float, 256> kept {};
    std::size_t at { 0 }, by { 0 };
    float process(float x) noexcept
    {
        kept[at & 255] = x;
        const float y = kept[(at + 256 - by) & 255];
        ++at;
        return y;
    }
    void clear() noexcept { kept.fill(0.0f); at = 0; }
};

enum class Fade { None, Out, In };

} // namespace

struct OrionValvraMeters
{
    float inputDb, inputPeakDb, outputDb, outputPeakDb, sagPercent, warmup, thermal, reductionDb, bhH, bhM, bhMs, score;
    int32_t reason;
};

namespace {

using Values = std::array<float, kCount>;

int choiceOf(const Values& p, int i) noexcept { return static_cast<int>(std::lround(p[static_cast<std::size_t>(i)])); }
int modeOf(const Values& p) noexcept { return std::clamp(choiceOf(p, kMode), 0, 4); }
int factorOf(const Values& p) noexcept { return 1 << std::clamp(choiceOf(p, kQuality), 0, 3); }
bool usesRack(const Values& p) noexcept { return p[kExpansion] >= 0.5f; }
bool usesLimiter(const Values& p) noexcept { return p[kLimiter] >= 1.5f; }
bool midSide(const Values& p) noexcept { return choiceOf(p, kRouting) == 1; }
int profileOf(const Values& p) noexcept
{
    const int chosen = choiceOf(p, kProfile);
    return chosen > 0 ? std::clamp(chosen, 1, 5) - 1 : modeOf(p);
}

// Which parameters make up the circuit: changing one has it built anew.
bool shapes(int i) noexcept
{
    switch (i)
    {
        case kMode: case kProfile: case kRealism: case kQuality: case kSpread: case kCvMode: case kMains: case kCvBias:
        case kStages: case kInputTrafo: case kOutputTrafo: case kRouting: case kSeed: return true;
        default: return i >= kStage0;
    }
}

dsp::TubeAmpChainConfig configOf(const Values& p, uint64_t seed)
{
    dsp::TubeAmpChainConfig cfg;
    switch (modeOf(p))
    {
        case 1: cfg = dsp::chain_presets::MarshallMode(); break;
        case 2: cfg = dsp::chain_presets::CultureVultureMode(static_cast<dsp::CultureVultureVoicing>(std::clamp(choiceOf(p, kCvMode), 0, 2))); break;
        case 3: cfg = dsp::chain_presets::RNDIMode(); break;
        case 4: cfg = dsp::chain_presets::HiFi300BMode(); break;
        default: cfg = dsp::chain_presets::V72Preamp(); break;
    }
    cfg.variationSeed = seed;
    cfg.variationDistribution = static_cast<dsp::VariationDistribution>(std::clamp(choiceOf(p, kSpread), 0, 3));
    cfg.mainsFrequencyHz = choiceOf(p, kMains) == 0 ? 50.0 : 60.0;
    cfg.suppressorBiasOffsetV = static_cast<double>(p[kCvBias]);

    const int stages = choiceOf(p, kStages);
    if (stages > 0)
    {
        const int n = std::clamp(stages, 1, dsp::TubeAmpChainConfig::kMaxStages);
        for (int i = std::max(cfg.numStages, 1); i < n; ++i)
            cfg.stages[static_cast<std::size_t>(i)] = cfg.stages[static_cast<std::size_t>(i - 1)];
        cfg.numStages = n;
    }
    const int in = choiceOf(p, kInputTrafo), out = choiceOf(p, kOutputTrafo);
    if (in == 1) cfg.useInputTransformer = false;
    else if (in >= 2) { cfg.useInputTransformer = true; cfg.inputTrafoConfig = transformer(in, cfg.inputTrafoConfig); }
    if (out == 1) cfg.useOutputTransformer = false;
    else if (out >= 2) { cfg.useOutputTransformer = true; cfg.outputTrafoConfig = transformer(out, cfg.outputTrafoConfig); }

    for (int i = 0; i < cfg.numStages && i < dsp::TubeAmpChainConfig::kMaxStages; ++i)
    {
        auto& s = cfg.stages[static_cast<std::size_t>(i)];
        const int at = kStage0 + i * 4;
        if (const auto* tube = tubeOf(choiceOf(p, at))) s.tube = *tube;
        switch (choiceOf(p, at + 1))
        {
            case 1: s.topology = dsp::TubeTopology::CommonCathode; break;
            case 2: s.topology = dsp::TubeTopology::CathodeFollower; break;
            case 3: s.topology = dsp::TubeTopology::SRPP; break;
            case 4: s.topology = dsp::TubeTopology::LongTailedPair; break;
            case 5: s.topology = dsp::TubeTopology::Cascode; break;
            default: break;
        }
        const float db = p[static_cast<std::size_t>(at + 2)], bias = p[static_cast<std::size_t>(at + 3)];
        if (std::abs(db) > 1.0e-3f) s.inputVoltageSwing *= std::pow(10.0, static_cast<double>(db) / 20.0);
        if (std::abs(bias) > 1.0e-4f) s.Vg_bias += static_cast<double>(bias);
    }

    const int prof = profileOf(p);
    const auto& spec = kProfiles[static_cast<std::size_t>(prof)];
    const float real = mapRealism(p[kRealism]);
    cfg.realismAmount = real;
    cfg.feedbackAmount = static_cast<double>(real * spec.feedback);
    if (prof == 1)
    {
        cfg.nfbLoopGain = std::min(3.0, cfg.nfbLoopGain + static_cast<double>(real * spec.feedback) * dsp::TubeAmpChainConfig::kEnvelopeToLoopGainC9);
        cfg.feedbackAmount = 0.0;
    }
    cfg.transformerLoading = static_cast<double>(real * spec.loading);
    cfg.interstageDAAmount = static_cast<double>(real * spec.da);
    cfg.interstageDATau = prof == 2 ? 0.55 : prof == 4 ? 0.25 : 0.38;
    cfg.feedbackVoicing = prof == 2 ? dsp::FeedbackVoicing::LowFeedback
                        : prof == 3 ? dsp::FeedbackVoicing::IronDamping
                        :             dsp::FeedbackVoicing::Controlled;
    return cfg;
}

// The drives at which a circuit's loudness is measured, by what it takes to even it out at unity drive.
constexpr std::array<float, 5> kProbes { 0.0625f, 0.375f, 0.9375f, 1.75f, 3.0f };

// Everything that is built when a setting of the circuit changes.
struct Circuit
{
    Values p {};
    dsp::TubeAmpChain left, right;
    dsp::PowerSupplySag psu;
    bool shared { false };
    dsp::PolyphaseOversampler<2> os2L, os2R;
    dsp::PolyphaseOversampler<4> os4L, os4R;
    dsp::PolyphaseOversampler<8> os8L, os8R;
    float rackCore { 1.0f }, rackWow { 1.0f }, rackMemory { 1.0f };
    std::array<float, kProbes.size()> even {};
    double rate { 0.0 };
    // Whether it is built. Until then the sound goes past it.
    bool ready { false };

    // Whether it is what `values` ask for, at `sr`.
    bool fits(const Values& values, double sr) const noexcept
    {
        if (!ready || rate != sr) return false;
        for (int i = 0; i < kCount; ++i)
            if (shapes(i) && p[static_cast<std::size_t>(i)] != values[static_cast<std::size_t>(i)]) return false;
        return true;
    }

    // Has it as if it had been on for a while: cold, the tubes' bias takes half a second to settle, with a thump first.
    // It takes a tenth of a second, or a few: never on the audio thread.
    void build(const Values& values, double sr)
    {
        p = values;
        rate = sr;
        // The two sides are two units that differ a little, unless they carry the middle and the sides.
        const uint64_t seedL = (static_cast<uint64_t>(std::max(p[kSeed], 0.0f)) * 0x9E3779B97F4A7C15ULL) ^ 0xA5A5A5A5A5A5A5A5ULL;
        const uint64_t seedR = midSide(p) ? seedL : seedL ^ 0x123456789ABCDEFULL;
        const auto cfgL = configOf(p, seedL);
        const double inner = sr * static_cast<double>(factorOf(p));
        left.setup(cfgL, inner);
        right.setup(configOf(p, seedR), inner);

        const auto vary = dsp::makeVariation(seedL ^ 0xD6E8FEB86659FD93ULL, cfgL.variationDistribution);
        rackCore = static_cast<float>(vary.tapeCoreK_scale);
        rackWow = static_cast<float>(vary.tapeWow_scale);
        rackMemory = static_cast<float>(vary.optoMemoryTau_scale);

        shared = cfgL.enablePSUSag && !midSide(p);
        left.setExternalPSUMode(shared);
        right.setExternalPSUMode(shared);
        if (shared)
        {
            auto rail = cfgL.psu;
            rail.sampleRate = inner;
            psu.setParams(rail);
            psu.reset();
            const uint64_t bits = seedL ^ 0xF39E91E1A7E7A8B1ULL;
            psu.setRipplePhase(static_cast<double>(bits & 0xFFFFFFFFULL) / 4294967295.0 * 6.283185307179586);
            left.setExternalVb(cfgL.psu.Vb_nominal);
            right.setExternalVb(cfgL.psu.Vb_nominal);
        }
        for (int i = static_cast<int>(0.5 * inner); i > 0; --i)
        {
            double l = 0.0, r = 0.0;
            step(l, &r);
        }
        for (std::size_t i = 0; i < kProbes.size(); ++i) even[i] = probe(kProbes[i], inner) * kProbes[i];
        os2L.reset(); os2R.reset(); os4L.reset(); os4R.reset(); os8L.reset(); os8R.reset();
        ready = true;
    }

    // What brings a tone at -18 dBFS back to its level after this circuit, with this drive.
    float probe(float drive, double inner)
    {
        const std::unique_ptr<dsp::TubeAmpChain> unit(new (std::nothrow) dsp::TubeAmpChain(left));
        if (!unit) return 1.0f;
        const double level = 0.125 * 1.41421356, push = static_cast<double>(drive * kDriveScale[static_cast<std::size_t>(modeOf(p))]);
        // The Culture Vulture's bias moves with the sound for a good while before its level is what it stays.
        const bool slow = modeOf(p) == 2;
        const int settle = static_cast<int>((slow ? 0.6 : 0.006) * inner), heard = static_cast<int>((slow ? 0.1 : 0.010) * inner);
        double sum = 0.0, square = 0.0;
        for (int i = 0; i < settle + heard; ++i)
        {
            const auto tone = [&](double hz) { return std::sin(6.283185307179586 * hz * i / inner); };
            // It also treats low and high sounds unlike: a chord stands for both.
            const double x = slow ? (tone(110.0) + tone(440.0) + tone(1500.0)) * 0.57735 : tone(1000.0);
            const double y = unit->process(level * push * x);
            if (i >= settle) { sum += y; square += y * y; }
        }
        const double mean = sum / heard, rms = std::sqrt(std::max(square / heard - mean * mean, 0.0));
        return std::isfinite(rms) ? static_cast<float>(std::clamp(0.125 / std::max(rms, 1.0e-6), 0.01, 30.0)) : 1.0f;
    }

    // That, for any drive. What is between is found by what it takes at unity drive, which changes slowly.
    float evened(float drive) const noexcept
    {
        std::size_t i = 1;
        while (i + 1 < kProbes.size() && drive > kProbes[i]) ++i;
        const float at = std::clamp((drive - kProbes[i - 1]) / (kProbes[i] - kProbes[i - 1]), 0.0f, 1.0f);
        return (even[i - 1] + (even[i] - even[i - 1]) * at) / std::max(drive, kProbes[0]);
    }

    int latency() const noexcept
    {
        int late = usesRack(p) ? dsp::ExpansionRack::latencyInBaseSamples() : 0;
        switch (factorOf(p))
        {
            case 2: late += dsp::PolyphaseOversampler<2>::latencyInBaseSamples(); break;
            case 4: late += dsp::PolyphaseOversampler<4>::latencyInBaseSamples(); break;
            case 8: late += dsp::PolyphaseOversampler<8>::latencyInBaseSamples(); break;
            default: break;
        }
        return late;
    }

    void step(double& l, double* r) noexcept
    {
        if (shared)
        {
            const double vb = psu.currentVb();
            left.setExternalVb(vb);
            l = left.process(l);
            double amps = left.lastTotalIp();
            if (r)
            {
                right.setExternalVb(vb);
                *r = right.process(*r);
                amps += right.lastTotalIp();
            }
            psu.process(amps);
            return;
        }
        l = left.process(l);
        if (r) *r = right.process(*r);
    }

    template <class Os>
    void oversampled(Os& osL, Os& osR, double& l, double* r) noexcept
    {
        auto upL = osL.upsample(l);
        if (r)
        {
            auto upR = osR.upsample(*r);
            for (std::size_t i = 0; i < upL.size(); ++i) step(upL[i], &upR[i]);
            *r = osR.downsample(upR);
        }
        else
            for (auto& v : upL) step(v, nullptr);
        l = osL.downsample(upL);
    }

    void play(double& l, double* r) noexcept
    {
        switch (factorOf(p))
        {
            case 2: oversampled(os2L, os2R, l, r); break;
            case 4: oversampled(os4L, os4R, l, r); break;
            case 8: oversampled(os8L, os8R, l, r); break;
            default: step(l, r); break;
        }
    }

};

// The circuits built last, at rest: a track that starts anew, a bounce or an undo finds its own here.
struct Kept
{
    std::mutex turn;
    std::array<std::shared_ptr<const Circuit>, 48> all;
    std::size_t at { 0 };

    std::shared_ptr<const Circuit> of(const Values& values, double sr)
    {
        {
            const std::lock_guard<std::mutex> held(turn);
            for (const auto& c : all)
                if (c && c->fits(values, sr)) return c;
        }
        auto made = std::make_shared<Circuit>();
        made->build(values, sr);
        const std::lock_guard<std::mutex> held(turn);
        all[at++ % all.size()] = made;
        return made;
    }

    std::shared_ptr<const Circuit> found(const Values& values, double sr)
    {
        const std::lock_guard<std::mutex> held(turn);
        for (const auto& c : all)
            if (c && c->fits(values, sr)) return c;
        return nullptr;
    }
};

Kept& kept()
{
    static Kept k;
    return k;
}

// Where the building of the next circuit is. The audio thread moves it from None to Asked and from Ready to None, the thread
// that builds from Asked to Ready: `next` and `asked` are only touched by the one whose turn it is.
enum Turn : int { kNone, kAsked, kReady };

} // namespace

struct OrionValvra
{
    Values want {}, asked {};
    double sr { 48000.0 };
    bool prepared { false }, here { false }, broken { false };
    // The one that plays, the next one, and what they were before anything played through them.
    std::unique_ptr<Circuit> now, next;
    std::shared_ptr<const Circuit> rest, nextRest;
    std::atomic<int> turn { kNone };
    dsp::ExpansionRack rack;
    dsp::TruePeakLimiter limiter;
    Delay dryL, dryR;
    Ramp drive, inTrim, outGain, mix, match, even, realism, rackAmount, rackMix, delta;
    Fade fade { Fade::None };
    int fadeAt { 0 }, fadeLength { 480 }, sinceChange { 0 }, safety { 0 };
    // Whether nothing has played since it was made ready.
    bool pending { false }, fresh { true };
    int warmupAsked { 0 };
    uint64_t rng { 1 };
    // How long nothing has come in, and how open it is: a track that is silent adds no hum to the mix.
    int quiet { 1 << 24 };
    float open { 0.0f };
    double humL { 0.0 }, humR { 0.0 };
    OrionValvraMeters meters {};

    OrionValvra() : now(new Circuit()), next(new Circuit()) {}

    int latency() const noexcept { return now->latency() + (usesLimiter(now->p) ? limiter.currentLatencyInSamples() : 0); }

    static void put(Circuit& into, std::shared_ptr<const Circuit>& at, std::shared_ptr<const Circuit> built, const Values& values)
    {
        into = *built;
        into.p = values;
        at = std::move(built);
    }

    // The thread that builds calls this.
    void work()
    {
        if (turn.load(std::memory_order_acquire) != kAsked) return;
        put(*next, nextRest, kept().of(asked, sr), asked);
        turn.store(kReady, std::memory_order_release);
    }

    // Puts what goes with the circuit around it.
    void around() noexcept
    {
        rack.setVariation(now->rackCore, now->rackWow, now->rackMemory);
        rack.setMode(static_cast<dsp::ExpansionMode>(std::clamp(choiceOf(now->p, kExpansion), 0, 4)));
        limiter.setBypass(!usesLimiter(now->p));
        limiter.setLookaheadMs(now->p[kLookaheadMs]);
        dryL.by = dryR.by = static_cast<std::size_t>(std::clamp(now->latency(), 0, 255));
    }

    void take() noexcept
    {
        broken = false;
        std::swap(now, next);
        std::swap(rest, nextRest);
        turn.store(kNone, std::memory_order_release);
        around();
        targets(false);
        even.snap(even.to);
        match.snap(match.to);
    }

    float matchDb() const noexcept
    {
        switch (choiceOf(want, kLevelMatch))
        {
            case 1: return kModeTrimDb[static_cast<std::size_t>(modeOf(now->p))];
            case 2: return std::clamp(want[kAnalyzedDb], -24.0f, 24.0f);
            default: return 0.0f;
        }
    }

    void targets(bool snap) noexcept
    {
        const auto go = [snap](Ramp& r, float v) { if (snap) r.snap(v); else r.set(v); };
        go(drive, want[kDrive]);
        go(inTrim, gainOf(want[kInputDb]));
        go(outGain, gainOf(want[kOutputDb]));
        go(mix, want[kMix]);
        go(match, gainOf(matchDb()));
        go(even, choiceOf(want, kLevelMatch) == 3 ? now->evened(want[kDrive]) : 1.0f);
        go(realism, mapRealism(want[kRealism]));
        go(rackAmount, want[kExpansionAmount]);
        go(rackMix, want[kExpansionMix]);
        go(delta, want[kDelta] >= 0.5f ? 1.0f : 0.0f);
    }

    // Starts anew with the circuit as it is.
    void reset() noexcept
    {
        fade = Fade::None;
        safety = 0;
        if (rest)
        {
            const Values values = now->p;
            *now = *rest;
            now->p = values;
        }
        rack.reset();
        limiter.reset();
        dryL.clear();
        dryR.clear();
        around();
        targets(true);
        rng = (static_cast<uint64_t>(std::max(now->p[kSeed], 0.0f)) * 0x91E10DA5C79E7B1DULL) ^ 0xA5A55A5A12345678ULL;
        if (rng == 0) rng = 1;
        humL = static_cast<double>(rng & 0xFFFF) / 65535.0 * 6.283185307179586;
        humR = static_cast<double>((rng >> 16) & 0xFFFF) / 65535.0 * 6.283185307179586;
        meters = {};
        meters.inputDb = meters.inputPeakDb = meters.outputDb = meters.outputPeakDb = -120.0f;
        fresh = true;
        quiet = 1 << 24;
        open = 0.0f;
    }

    // Not while `work` may run.
    void prepare(double rate, bool buildHere)
    {
        sr = rate;
        here = buildHere;
        for (Ramp* r : { &drive, &inTrim, &outGain, &mix, &match, &even, &realism, &rackAmount, &rackMix, &delta }) r->time(sr, 0.020);
        fadeLength = std::max(1, static_cast<int>(0.010 * sr));
        rack.prepare(sr);
        limiter.prepare(sr);
        turn.store(kNone, std::memory_order_relaxed);
        pending = broken = false;
        now->p = want;
        if (auto built = here ? kept().of(want, sr) : kept().found(want, sr))
            put(*now, rest, std::move(built), want);
        else
        {
            // The sound goes past it until it is built.
            now->ready = false;
            rest = nullptr;
            asked = want;
            turn.store(kAsked, std::memory_order_release);
        }
        reset();
        prepared = true;
    }

    void set(int i, float v) noexcept
    {
        if (i < 0 || i >= kCount || !std::isfinite(v) || want[static_cast<std::size_t>(i)] == v) return;
        want[static_cast<std::size_t>(i)] = v;
        if (shapes(i) || i == kExpansion || i == kLimiter || i == kLookaheadMs)
        {
            pending = true;
            sinceChange = 0;
        }
    }

    double noise() noexcept
    {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        return static_cast<double>(rng & 0xFFFFFFULL) / 8388608.0 - 1.0;
    }

    // What leaks between the two sides, and the hum and hiss of the circuit.
    void leak(float real, float& l, float* r) noexcept
    {
        const auto& spec = kProfiles[static_cast<std::size_t>(profileOf(now->p))];
        const float recommended = std::max(0.05f, mapRealism(spec.realism));
        const float scale = std::clamp(real / recommended, 0.0f, 1.0f);
        const float busy = std::clamp(static_cast<float>(r ? 0.5 * (now->left.currentInteractionDrive() + now->right.currentInteractionDrive())
                                                          : now->left.currentInteractionDrive()), 0.0f, 1.0f);
        const float noiseDb = std::min(profileOf(now->p) >= 3 ? -82.0f : -70.0f, spec.noiseDb - (1.0f - scale) * 18.0f - (1.0f - busy) * 7.0f);
        const float hiss = gainOf(noiseDb) * (0.35f + 0.65f * busy);
        if (r)
        {
            const float cross = gainOf(spec.crosstalkDb - (1.0f - scale) * 18.0f - (1.0f - busy) * 6.0f), was = l;
            l += *r * cross;
            *r += was * cross;
        }
        constexpr double kTurn = 6.283185307179586;
        const double turn = kTurn * std::max(1.0, now->left.mainsFrequencyHz()) / sr;
        if ((humL += turn) >= kTurn) humL -= kTurn;
        if ((humR += turn * 1.003) >= kTurn) humR -= kTurn;
        l += static_cast<float>(hiss * (0.65 * noise() + 0.35 * std::sin(humL)));
        if (r) *r += static_cast<float>(hiss * (0.65 * noise() + 0.35 * std::sin(humR)));
    }

    float faded()
    {
        if (fade == Fade::None) return 1.0f;
        const float t = static_cast<float>(fadeAt) / static_cast<float>(fadeLength);
        const float gain = fade == Fade::Out ? 1.0f - t : t;
        if (++fadeAt >= fadeLength)
        {
            if (fade == Fade::Out)
            {
                take();
                fade = Fade::In;
            }
            else
                fade = Fade::None;
            fadeAt = 0;
        }
        return gain;
    }

    void process(float* L, float* R, int frames)
    {
        if (!prepared || frames <= 0) return;
        const NoDenormals quick;
        if (fresh && pending && here)
        {
            // Set after it was made ready: a render starts with the circuit it is to have.
            pending = false;
            turn.store(kNone, std::memory_order_relaxed);
            put(*now, rest, kept().of(want, sr), want);
            reset();
        }
        fresh = false;
        if (warmupAsked != 0)
        {
            warmupAsked = 0;
            now->left.warmupAllStages();
            now->right.warmupAllStages();
        }
        // A knob being turned has the circuit built only once it rests.
        sinceChange = std::min(sinceChange + frames, 1 << 24);
        if (pending && turn.load(std::memory_order_acquire) == kNone && sinceChange > static_cast<int>(0.040 * sr))
        {
            pending = false;
            asked = want;
            turn.store(kAsked, std::memory_order_release);
        }
        if (here) work();
        if (fade == Fade::None && turn.load(std::memory_order_acquire) == kReady)
        {
            fade = Fade::Out;
            fadeAt = 0;
        }
        targets(false);
        limiter.setCeilingDb(want[kCeilingDb]);

        if (!now->ready)
        {
            const float left = fade == Fade::Out ? 1.0f : 0.0f;
            for (int n = 0; n < frames; ++n)
            {
                const float g = left > 0.0f ? faded() : 1.0f;
                L[n] = dryL.process(std::isfinite(L[n]) ? L[n] : 0.0f) * g;
                if (R) R[n] = dryR.process(std::isfinite(R[n]) ? R[n] : 0.0f) * g;
            }
            return;
        }
        double inE = 0.0, inPeak = 0.0, outE = 0.0, peak = 0.0;
        for (int n = 0; n < frames; ++n)
        {
            // Far over full scale there is nothing to model.
            const auto sane = [](float x) { return std::isfinite(x) ? std::clamp(x, -16.0f, 16.0f) : 0.0f; };
            const float inL = sane(L[n]), inR = R ? sane(R[n]) : 0.0f;
            const float trim = inTrim.next(), push = drive.next() * kDriveScale[static_cast<std::size_t>(modeOf(now->p))];
            const float wetPart = mix.next(), real = realism.next(), level = match.next() * outGain.next(), diff = delta.next();
            const double evened = even.next();
            rack.setAmount(rackAmount.next());
            rack.setMix(rackMix.next());
            const float heldL = dryL.process(inL) * trim, heldR = R ? dryR.process(inR) * trim : 0.0f;
            const double tl = static_cast<double>(inL) * trim, tr = static_cast<double>(inR) * trim;
            inE += tl * tl + tr * tr;
            inPeak = std::max({ inPeak, std::abs(tl), std::abs(tr) });

            double l = tl * push, r = tr * push;
            const bool ms = R && midSide(now->p);
            constexpr double kHalf = 0.70710678118654752440;
            if (ms) { const double m = kHalf * (l + r); r = kHalf * (l - r); l = m; }
            now->play(l, R ? &r : nullptr);
            if (ms) { const double m = l; l = kHalf * (m + r); r = kHalf * (m - r); }
            if (!std::isfinite(l) || !std::isfinite(r))
            {
                // It fell apart: silence until another is built.
                l = r = 0.0;
                if (!broken) { broken = pending = true; sinceChange = 1 << 20; }
            }
            l *= evened;
            r *= evened;
            if (usesRack(now->p)) rack.processStereo(l, R ? r : l, l, r);

            quiet = std::max(std::abs(inL), std::abs(inR)) > 1.0e-5f ? 0 : std::min(quiet + 1, 1 << 24);
            // At once open, so that no attack is softened.
            if (quiet < static_cast<int>(0.4 * sr)) open = 1.0f;
            else if ((open -= open * static_cast<float>(1.0 / (0.15 * sr))) < 1.0e-5f) open = 0.0f;

            const double mixL = (1.0 - wetPart) * heldL + wetPart * l, mixR = R ? (1.0 - wetPart) * heldR + wetPart * r : 0.0;
            // Measured as it is before the level is evened out: what `Analyze Match` needs.
            const double plain = evened > 0.0 ? 1.0 / evened : 1.0;
            const double plainL = (1.0 - wetPart) * heldL + wetPart * l * plain, plainR = R ? (1.0 - wetPart) * heldR + wetPart * r * plain : 0.0;
            outE += plainL * plainL + plainR * plainR;
            float yL = static_cast<float>(mixL * level), yR = static_cast<float>(mixR * level);
            if (diff > 0.0f)
            {
                yL += (static_cast<float>(l) - heldL - yL) * diff;
                yR += (static_cast<float>(r) - heldR - yR) * diff;
            }
            if (real > 1.0e-6f) leak(real * wetPart, yL, R ? &yR : nullptr);
            const float g = faded() * open;
            yL *= g;
            yR *= g;
            if (fade != Fade::None) safety = static_cast<int>(0.05 * sr);
            if (safety > 0) { --safety; yL = softSafetyClip(yL); yR = softSafetyClip(yR); }
            L[n] = yL;
            if (R) R[n] = yR;
        }
        if (usesLimiter(now->p)) limiter.process(L, R, frames);
        else if (choiceOf(want, kLimiter) == 1)
        {
            const float top = std::max(gainOf(want[kCeilingDb]), 1.0e-4f);
            for (int n = 0; n < frames; ++n)
            {
                L[n] = top * std::tanh(L[n] / top);
                if (R) R[n] = top * std::tanh(R[n] / top);
            }
        }
        for (int n = 0; n < frames; ++n)
            peak = std::max({ peak, std::abs(static_cast<double>(L[n])), R ? std::abs(static_cast<double>(R[n])) : 0.0 });
        measure(inE, inPeak, outE, peak, frames * (R ? 2 : 1));
    }

    void measure(double inE, double inPeak, double outE, double peak, int values) noexcept
    {
        const auto slow = [](float& was, float now) { was = was <= -99.0f ? now : 0.96f * was + 0.04f * now; };
        slow(meters.inputDb, dbOf(std::sqrt(inE / values)));
        slow(meters.outputDb, dbOf(std::sqrt(outE / values)));
        meters.inputPeakDb = dbOf(inPeak);
        meters.outputPeakDb = dbOf(peak);
        meters.sagPercent = static_cast<float>(now->shared ? now->psu.sagPercent() : now->left.currentSagPercent());
        meters.reductionDb = usesLimiter(now->p) ? limiter.gainReductionDb() : 0.0f;
        meters.bhH = static_cast<float>(now->left.outputTrafoH());
        meters.bhM = static_cast<float>(now->left.outputTrafoM());
        meters.bhMs = static_cast<float>(now->left.outputTrafoMs());
        if (now->left.numStages() > 0)
        {
            meters.warmup = static_cast<float>(now->left.stage(0).warmupProgress());
            meters.thermal = static_cast<float>(std::abs(now->left.stage(0).thermalBiasShift()));
        }
        // How near it is to where this circuit is at its best, and what keeps it from there.
        const auto& spec = kProfiles[static_cast<std::size_t>(profileOf(now->p))];
        const float in = meters.inputDb, push = want[kDrive], top = meters.outputPeakDb;
        float score = 100.0f;
        if (in < -21.0f) score -= (-21.0f - in) * 8.0f;
        else if (in > -15.0f) score -= (in + 15.0f) * 8.0f;
        if (push < spec.driveMin) score -= (spec.driveMin - push) * 28.0f;
        else if (push > spec.driveMax) score -= (push - spec.driveMax) * 28.0f;
        if (top > -0.5f) score -= (top + 0.5f) * 12.0f;
        const float sag = profileOf(now->p) >= 3 ? 0.8f : 2.0f;
        if (meters.sagPercent > sag + 5.0f) score -= (meters.sagPercent - sag - 5.0f) * 2.5f;
        meters.score = std::clamp(score, 0.0f, 100.0f);
        meters.reason = in < -21.0f ? 1 : in > -15.0f ? 2 : push < spec.driveMin ? 3 : push > spec.driveMax ? 4
                      : top > -0.5f ? 5 : meters.sagPercent > 7.0f ? 6 : 0;
    }
};

extern "C" {

OrionValvra* orion_valvra_new()
{
    try { return new OrionValvra(); }
    catch (...) { return nullptr; }
}
void orion_valvra_free(OrionValvra* v) { delete v; }
void orion_valvra_prepare(OrionValvra* v, double rate, int32_t here) { v->prepare(rate, here != 0); }
void orion_valvra_work(OrionValvra* v) { v->work(); }
void orion_valvra_reset(OrionValvra* v) { if (v->prepared) v->reset(); }
void orion_valvra_set(OrionValvra* v, int32_t param, float value) { v->set(param, value); }
void orion_valvra_warm_up(OrionValvra* v) { v->warmupAsked = 1; }
int32_t orion_valvra_latency(const OrionValvra* v) { return v->prepared ? v->latency() : 0; }
void orion_valvra_process(OrionValvra* v, float* left, float* right, int32_t frames) { v->process(left, right, frames); }
void orion_valvra_meters(const OrionValvra* v, OrionValvraMeters* out) { *out = v->meters; }

} // extern "C"
