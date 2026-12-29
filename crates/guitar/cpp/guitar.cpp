// The guitar rig of Orion-Studio: a chain of the effects of Soundshed Guitar's core (cpp/core), behind a C interface.
// Licence: AGPL-3.0, as Soundshed Guitar.
//
// Two threads work on a rig. The one that plays only runs effects, sets their parameters and takes the next chain. The one that
// builds reads the rig's text, makes effects, loads files, works out what a parameter needs worked out, and frees what has gone.

#include "dsp/effects/BuiltinEffects.h"

#include <nlohmann/json.hpp>

#include <algorithm>
#include <array>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <vector>
#if defined(__SSE2__) || defined(_M_X64)
#include <immintrin.h>
#endif

using nlohmann::json;
using namespace guitarfx;

namespace guitarfx::util
{
void AppendSessionLog(std::string_view) {}
void AppendSessionLog(const std::filesystem::path&, std::string_view) {}
} // namespace guitarfx::util

namespace
{
struct NoDenormals
{
#if defined(__SSE2__) || defined(_M_X64)
    unsigned int was{_mm_getcsr()};
    NoDenormals() noexcept { _mm_setcsr(was | 0x8040u); }
    ~NoDenormals() { _mm_setcsr(was); }
#else
    NoDenormals() noexcept {}
    ~NoDenormals() {}
#endif
    NoDenormals(const NoDenormals&) = delete;
    NoDenormals& operator=(const NoDenormals&) = delete;
};

// What makes no sense in a chain in a row, or needs what this app does otherwise.
bool offered(const EffectTypeInfo& t)
{
    return t.type != EffectGuids::kMixer && t.type != EffectGuids::kSplitter && t.type != EffectGuids::kInputAnalyzer
        && t.type != EffectGuids::kGuitarToMidi;
}

const std::string& catalog()
{
    static const std::string text = []
    {
        RegisterAllEffects();
        json all = json::array();
        for (const auto& t : EffectRegistry::Instance().GetAllTypes())
        {
            if (!offered(t)) continue;
            json params = json::array(), presets = json::array();
            for (const auto& p : t.parameters)
            {
                json groups = json::array();
                for (const auto& l : p.labelInfo) groups.push_back(l.group);
                params.push_back({{"id", p.id}, {"name", p.displayName}, {"default", p.defaultValue}, {"min", p.minValue},
                                  {"max", p.maxValue}, {"unit", p.unit}, {"group", p.group}, {"advanced", p.advanced},
                                  {"step", p.step}, {"labels", p.labels}, {"label_groups", groups},
                                  {"log", p.taper == ParamTaper::Log}, {"when", p.visibleWhenKey}, {"when_values", p.visibleWhenValues}});
            }
            for (const auto& p : t.presets)
                presets.push_back({{"name", p.displayName}, {"default", p.isDefault}, {"values", p.parameters}});
            all.push_back({{"type", t.type}, {"name", t.displayName}, {"category", t.category}, {"about", t.description},
                           {"file", t.requiresResource ? t.resourceType : ""}, {"tempo", t.requiresTempo}, {"params", params}, {"presets", presets}});
        }
        return all.dump(-1, ' ', false, json::error_handler_t::replace);
    }();
    return text;
}

// The longest block an effect is given.
constexpr int kBlock = 256;

struct Node
{
    int id{0};
    std::string type;
    std::unique_ptr<EffectProcessor> fx;
    std::map<std::string, double> set;
    std::vector<std::string> files;
    bool loaded{true}, tempo{false};
    // The playing thread's own.
    float open{-1.0f};
    std::atomic<float> level{0.0f};
};

struct Change
{
    Node* node;
    std::string key;
    double value;
};

struct Chain
{
    struct Step { Node* node; bool on; };
    std::vector<Step> steps;
    std::vector<Change> changes;
    std::vector<std::shared_ptr<Node>> held;
    // Other effects or another order: it is faded over.
    bool other{false};
};

std::filesystem::path pathOf(const std::string& utf8)
{
    return std::filesystem::path(std::u8string(reinterpret_cast<const char8_t*>(utf8.data()), utf8.size()));
}
} // namespace

struct OrionGuitar
{
    double sr{48000.0};
    bool prepared{false}, here{false};
    // The building thread's own.
    std::vector<std::shared_ptr<Node>> nodes;
    std::vector<int> order;
    std::uint64_t rebuildsSeen{0};
    // What is asked for, and what is said about it.
    std::mutex asking;
    std::string wanted, status{"{}"};
    bool asked{false};
    std::atomic<Chain*> incoming{nullptr}, retired{nullptr};
    // Held by the playing thread for a block, and by the other to swap in what it worked out.
    std::atomic_flag gate = ATOMIC_FLAG_INIT;
    // The playing thread's own.
    Chain* now{nullptr};
    float fade{0.0f}, inNow{1.0f}, outNow{1.0f};
    bool leaving{false};
    double bpm{0.0};
    std::array<std::array<float, kBlock>, 6> work{};
    std::atomic<int> latency{0};
    std::atomic<float> inPeak{0.0f}, outPeak{0.0f};

    ~OrionGuitar()
    {
        delete now;
        delete incoming.load();
        delete retired.load();
    }

    void say(const json& s)
    {
        const std::lock_guard<std::mutex> held(asking);
        status = s.dump(-1, ' ', false, json::error_handler_t::replace);
    }

    std::shared_ptr<Node> make(int id, const std::string& type, const std::map<std::string, double>& set, const std::vector<std::string>& files)
    {
        auto n = std::make_shared<Node>();
        n->id = id;
        n->type = type;
        n->set = set;
        n->files = files;
        n->fx = EffectRegistry::Instance().Create(type);
        if (!n->fx) return nullptr;
        const auto info = EffectRegistry::Instance().GetTypeInfo(type);
        n->tempo = info && info->requiresTempo;
        if (info)
            for (const auto& p : info->parameters) n->fx->SetParam(p.id, p.defaultValue);
        for (const auto& [key, value] : set) n->fx->SetParam(key, value);
        if (info && info->requiresResource) n->loaded = load(*n, info->resourceType);
        n->fx->Prepare(sr, kBlock);
        if (auto work = n->fx->TakeDeferredRebuild())
        {
            work->Build();
            n->fx->CommitDeferredRebuild(*work);
        }
        n->fx->Reset();
        return n;
    }

    static bool load(Node& n, const std::string& kind)
    {
        std::vector<ResourceRef> refs;
        std::vector<std::filesystem::path> paths;
        for (const auto& f : n.files)
        {
            if (f.empty()) continue;
            ResourceRef ref;
            ref.resourceType = kind;
            ref.filePath = pathOf(f);
            paths.push_back(ref.filePath);
            refs.push_back(std::move(ref));
        }
        return !paths.empty() && n.fx->LoadResources(refs, paths);
    }

    // The building thread: what is asked for becomes a chain, and what has gone is freed.
    void build()
    {
        delete retired.exchange(nullptr, std::memory_order_acq_rel);
        finish();
        std::string text;
        {
            const std::lock_guard<std::mutex> held(asking);
            if (!asked) return;
            asked = false;
            text = wanted;
        }
        RegisterAllEffects();
        const json rig = json::parse(text, nullptr, false);
        if (!rig.is_object()) return;
        auto next = std::make_unique<Chain>();
        // One that was never taken: what it was to change is still to be changed.
        hold();
        const std::unique_ptr<Chain> missed(incoming.exchange(nullptr, std::memory_order_acq_rel));
        release();
        std::vector<std::shared_ptr<Node>> kept;
        std::vector<int> then;
        json said = json::object();
        for (const auto& j : rig.value("nodes", json::array()))
        {
            if (!j.is_object() || kept.size() >= 64) continue;
            const int id = j.value("id", 0);
            const std::string type = j.value("type", std::string{});
            const auto files = j.value("files", std::vector<std::string>{});
            std::map<std::string, double> set;
            if (j.contains("params") && j["params"].is_object())
                for (const auto& [key, value] : j["params"].items())
                    if (value.is_number() && std::isfinite(value.get<double>())) set[key] = value.get<double>();
            std::shared_ptr<Node> node;
            for (const auto& n : nodes)
                if (n->id == id && n->type == type && n->files == files) node = n;
            if (node) differences(*node, set, *next);
            else node = make(id, type, set, files);
            if (!node) continue;
            const bool on = j.value("on", true);
            next->steps.push_back({node.get(), on});
            said[std::to_string(id)] = {{"loaded", node->loaded}};
            kept.push_back(node);
            then.push_back(id);
        }
        next->other = then != order || kept != nodes || (missed && missed->other);
        next->held = kept;
        if (missed)
        {
            std::vector<Change> changes;
            for (auto& c : missed->changes)
                if (std::any_of(kept.begin(), kept.end(), [&c](const auto& n) { return n.get() == c.node; })) changes.push_back(std::move(c));
            changes.insert(changes.end(), std::make_move_iterator(next->changes.begin()), std::make_move_iterator(next->changes.end()));
            next->changes = std::move(changes);
        }
        nodes = std::move(kept);
        order = std::move(then);
        say({{"nodes", said}});
        incoming.store(next.release(), std::memory_order_release);
    }

    static void differences(Node& n, const std::map<std::string, double>& set, Chain& into)
    {
        for (const auto& [key, value] : set)
        {
            const auto was = n.set.find(key);
            if (was == n.set.end() || was->second != value) into.changes.push_back({&n, key, value});
        }
        if (const auto info = EffectRegistry::Instance().GetTypeInfo(n.type))
            for (const auto& p : info->parameters)
                if (n.set.contains(p.id) && !set.contains(p.id)) into.changes.push_back({&n, p.id, p.defaultValue});
        n.set = set;
    }

    // Works out what a parameter only recorded, such as another length of a cabinet's response.
    void finish()
    {
        const auto asks = DeferredRebuild::RequestCount();
        if (asks == rebuildsSeen) return;
        rebuildsSeen = asks;
        for (const auto& n : nodes)
        {
            std::unique_ptr<DeferredRebuild> work;
            hold();
            work = n->fx->TakeDeferredRebuild();
            release();
            if (!work) continue;
            work->Build();
            hold();
            n->fx->CommitDeferredRebuild(*work);
            release();
        }
    }

    void hold() noexcept { while (gate.test_and_set(std::memory_order_acquire)) {} }
    void release() noexcept { gate.clear(std::memory_order_release); }

    void prepare(double rate, bool buildHere)
    {
        sr = rate;
        here = buildHere;
        // Made anew for the rate.
        nodes.clear();
        order.clear();
        delete incoming.exchange(nullptr);
        delete retired.exchange(nullptr);
        delete now;
        now = nullptr;
        fade = 0.0f;
        leaving = false;
        {
            const std::lock_guard<std::mutex> held(asking);
            asked = !wanted.empty();
        }
        if (here) build();
        take();
        fade = now ? 1.0f : 0.0f;
        inNow = outNow = -1.0f;
        delays();
        prepared = true;
    }

    void ask(std::string text)
    {
        const std::lock_guard<std::mutex> held(asking);
        if (text == wanted) return;
        wanted = std::move(text);
        asked = true;
    }

    void reset()
    {
        if (now)
            for (const auto& s : now->steps) s.node->fx->Reset();
    }

    // The playing thread: the next chain in place of this one, and the parameters it changes.
    bool take()
    {
        if (retired.load(std::memory_order_acquire) != nullptr) return false;
        Chain* next = incoming.exchange(nullptr, std::memory_order_acq_rel);
        if (!next) return false;
        for (const auto& c : next->changes) c.node->fx->SetParam(c.key, c.value);
        retired.store(now, std::memory_order_release);
        now = next;
        for (const auto& s : now->steps)
            if (bpm > 0.0 && s.node->tempo) s.node->fx->SetParam("bpm", bpm);
        return true;
    }

    void delays()
    {
        int all = 0;
        if (now)
            for (const auto& s : now->steps)
                if (s.on) all += std::max(s.node->fx->GetLatencySamples(), 0);
        latency.store(all, std::memory_order_relaxed);
    }

    void tempo(double t)
    {
        if (!(t > 0.0) || t == bpm) return;
        bpm = t;
        if (now)
            for (const auto& s : now->steps)
                if (s.node->tempo) s.node->fx->SetParam("bpm", bpm);
    }

    void process(float* L, float* R, int frames, double t, float inTo, float outTo)
    {
        if (!prepared || frames <= 0) return;
        if (here) build();
        const NoDenormals quick;
        for (int spins = 0; gate.test_and_set(std::memory_order_acquire); ++spins)
            if (spins > 200000) return;
        tempo(t);
        if (inNow < 0.0f) { inNow = inTo; outNow = outTo; }
        float peakIn = 0.0f, peakOut = 0.0f;
        for (int at = 0; at < frames; at += kBlock)
            block(L + at, R ? R + at : nullptr, std::min(kBlock, frames - at), inTo, outTo, peakIn, peakOut);
        delays();
        release();
        inPeak.store(peakIn, std::memory_order_relaxed);
        outPeak.store(peakOut, std::memory_order_relaxed);
    }

    void block(float* L, float* R, int n, float inTo, float outTo, float& peakIn, float& peakOut)
    {
        if (const Chain* next = incoming.load(std::memory_order_acquire))
        {
            // Another chain: this one goes out over a block, then the next comes in.
            if (!next->other || !now || leaving) leaving = !take() && leaving;
            else leaving = true;
        }
        if (!now)
        {
            // Until its amplifier is there: a guitar straight from the pickup would be far from what is to be heard.
            std::fill_n(L, n, 0.0f);
            if (R) std::fill_n(R, n, 0.0f);
            return;
        }
        float* a[2] = {work[0].data(), work[1].data()};
        float* b[2] = {work[2].data(), work[3].data()};
        const float stepIn = (inTo - inNow) / static_cast<float>(n);
        for (int i = 0; i < n; ++i)
        {
            inNow += stepIn;
            const auto sane = [](float x) { return std::isfinite(x) ? std::clamp(x, -16.0f, 16.0f) : 0.0f; };
            a[0][i] = sane(L[i]) * inNow;
            a[1][i] = R ? sane(R[i]) * inNow : a[0][i];
            peakIn = std::max({peakIn, std::abs(a[0][i]), std::abs(a[1][i])});
        }
        inNow = inTo;
        for (const auto& s : now->steps) step(s, a, b, n);
        const float target = leaving ? 0.0f : 1.0f, stepFade = (target - fade) / static_cast<float>(n);
        const float stepOut = (outTo - outNow) / static_cast<float>(n);
        for (int i = 0; i < n; ++i)
        {
            fade += stepFade;
            outNow += stepOut;
            const float g = fade * outNow;
            if (R)
            {
                L[i] = a[0][i] * g;
                R[i] = a[1][i] * g;
                peakOut = std::max({peakOut, std::abs(L[i]), std::abs(R[i])});
            }
            else
            {
                L[i] = 0.5f * (a[0][i] + a[1][i]) * g;
                peakOut = std::max(peakOut, std::abs(L[i]));
            }
        }
        fade = target;
        outNow = outTo;
    }

    // One effect: what comes out of it is in `a` again. Turning it on or off goes over a block.
    void step(const Chain::Step& s, float* (&a)[2], float* (&b)[2], int n)
    {
        Node& node = *s.node;
        const float to = s.on ? 1.0f : 0.0f;
        const float from = node.open < 0.0f ? to : node.open;
        node.open = to;
        if (from == 0.0f && to == 0.0f)
        {
            node.level.store(0.0f, std::memory_order_relaxed);
            return;
        }
        if (from == 0.0f) node.fx->Reset();
        node.fx->Process(a, b, n);
        float peak = 0.0f;
        for (int c = 0; c < 2; ++c)
            for (int i = 0; i < n; ++i)
            {
                float y = b[c][i];
                if (!std::isfinite(y)) y = 0.0f;
                y = std::clamp(y, -64.0f, 64.0f);
                if (from != to)
                {
                    const float g = from + (to - from) * static_cast<float>(i + 1) / static_cast<float>(n);
                    y = a[c][i] + (y - a[c][i]) * g;
                }
                b[c][i] = y;
                peak = std::max(peak, std::abs(y));
            }
        node.level.store(peak, std::memory_order_relaxed);
        std::swap(a[0], b[0]);
        std::swap(a[1], b[1]);
    }
};

namespace
{
// Copies as much of `text` as there is room for; how long it is.
std::int32_t copyOut(const std::string& text, char* into, std::int32_t room)
{
    if (into && room > 0) std::memcpy(into, text.data(), std::min(static_cast<std::size_t>(room), text.size()));
    return static_cast<std::int32_t>(text.size());
}

template <class F>
void guarded(F&& f) noexcept
{
    try { f(); }
    catch (...) {}
}
} // namespace

extern "C"
{
std::int32_t orion_guitar_catalog(char* into, std::int32_t room)
{
    try { return copyOut(catalog(), into, room); }
    catch (...) { return 0; }
}
OrionGuitar* orion_guitar_new()
{
    try { return new OrionGuitar(); }
    catch (...) { return nullptr; }
}
void orion_guitar_free(OrionGuitar* g) { guarded([&] { delete g; }); }
void orion_guitar_ask(OrionGuitar* g, const char* text, std::int32_t length) { guarded([&] { g->ask(std::string(text, static_cast<std::size_t>(length))); }); }
void orion_guitar_prepare(OrionGuitar* g, double rate, std::int32_t here) { guarded([&] { g->prepare(rate, here != 0); }); }
void orion_guitar_reset(OrionGuitar* g) { guarded([&] { g->reset(); }); }
void orion_guitar_work(OrionGuitar* g) { guarded([&] { g->build(); }); }
std::int32_t orion_guitar_latency(const OrionGuitar* g) { return g->latency.load(std::memory_order_relaxed); }
void orion_guitar_process(OrionGuitar* g, float* left, float* right, std::int32_t frames, double bpm, float in, float out)
{
    guarded([&] { g->process(left, right, frames, bpm, in, out); });
}
void orion_guitar_peaks(const OrionGuitar* g, float* in, float* out)
{
    *in = g->inPeak.load(std::memory_order_relaxed);
    *out = g->outPeak.load(std::memory_order_relaxed);
}
std::int32_t orion_guitar_status(OrionGuitar* g, char* into, std::int32_t room)
{
    try
    {
        const std::lock_guard<std::mutex> held(g->asking);
        return copyOut(g->status, into, room);
    }
    catch (...) { return 0; }
}
} // extern "C"
