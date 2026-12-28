#pragma once

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <functional>
#include <map>
#include <memory>
#include <optional>
#include <shared_mutex>
#include <string>
#include <vector>

#include "dsp/ParamTaper.h"
#include "presets/PresetTypes.h"

namespace guitarfx
{
class EffectProcessor;

/// What a picker shows for one enum choice beyond its label. Every field is optional.
struct ParamLabelInfo
{
    std::string group;    ///< top-level filter the picker draws as a tile, e.g. a pickup's family
    std::string subgroup; ///< heading within a group, e.g. a brand
    std::string icon;     ///< a picture the UI knows by this name
    std::string detail;   ///< one short line under the label
};

/**
 * Parameter definition for UI rendering.
 */
struct ParameterDef
{
    std::string id;
    std::string displayName;
    double defaultValue = 0.0;
    double minValue = 0.0;
    double maxValue = 1.0;
    std::string unit; // "dB", "Hz", "ms", "%", etc.
    std::string group;
    bool advanced = false;
    double step = 0.0;               // Step size for integer/discrete params (0 = continuous)
    std::vector<std::string> labels; // Enum labels for discrete params (e.g. {"Off","On"})
    // Older spellings of `id` that a stored node may still carry. CanonicalizeNodeParams
    // folds them onto `id`, so one parameter never occupies two keys in a node's param map
    // and the order the executor happens to apply them in cannot decide which value wins.
    std::vector<std::string> aliases;
    // How a knob, a MIDI controller or a DAW lane travels across min..max. Last, so the
    // positional initialisers effects use keep meaning what they did; absent means linear.
    ParamTaper taper = ParamTaper::Linear;
    // For an enum with too many choices for a knob: per-label detail for a picker, parallel to
    // `labels` (empty, or one entry per label), and how to draw the parameter. Display only;
    // the value is still the label's index.
    std::vector<ParamLabelInfo> labelInfo;
    // "" = the unit's usual control; "picker" = a flyout of the labels with their pictures;
    // "dropdown" = a plain list of the labels, where a knob would be.
    std::string control;
    // Shown only while the enum `visibleWhenKey` holds one of `visibleWhenValues`: a control that
    // means nothing in the current mode, such as one reverb machine's knob under another. Display
    // only; the parameter is still set, saved and automated. Empty key means always shown.
    std::string visibleWhenKey;
    std::vector<int> visibleWhenValues;
};

/// `def` on a log taper, for an effect that declares its parameters inline. The range must be
/// positive and increasing; AutomationNodeParamRangeTests holds every registered one to that.
[[nodiscard]] inline ParameterDef WithLogTaper(ParameterDef def)
{
    def.taper = ParamTaper::Log;
    return def;
}

/**
 * A reusable parameter template supplied by an effect type.
 *
 * Applying a template copies these values into a graph node. The node remains
 * self-contained after that point, so shared signal-chain presets never rely
 * on a user's local template library.
 */
struct EffectPresetDefinition
{
    std::string id;
    std::string displayName;
    bool isFactory = true;
    /// Applied to freshly added nodes of this effect type. When no preset is
    /// marked, the first factory preset is used. Lets an effect ship a neutral
    /// starting point without reordering its preset list, which would remap the
    /// enum indices that existing saved presets already reference.
    bool isDefault = false;
    std::map<std::string, double> parameters;
    std::vector<std::string> parameterOrder;
};

/**
 * Describes an available effect type.
 *
 * Type ID convention: UUID v4 string (e.g. "2eb53b40-6139-4696-8820-387ac56ffa91").
 * All canonical IDs are declared in EffectGuids.h.  Human-readable legacy strings
 * (e.g. "amp_nam") are kept in EffectTypeInfo::aliases so that existing presets
 * continue to load.  Never reuse or reassign a UUID once it has been shipped.
 * Recognised categories: amp, cab, eq, dynamics, dist, mod, delay, reverb, pitch, utility, synth
 */
struct EffectTypeInfo
{
    std::string type;        // Canonical UUID type ID (see EffectGuids.h)
    std::string displayName; // Human-readable name
    std::string category;    // "amp", "cab", "eq", "dynamics", "drive", "modulation", "delay", "reverb", "pitch",
                             // "utility", "synth"
    std::string description; // User-facing description
    bool requiresResource = false;
    bool requiresTempo = false; // If true, the effect receives current BPM via SetParam("bpm", bpm) each audio block
    std::string resourceType;   // "nam", "ir", etc. (if requiresResource is true)
    std::vector<std::string> resourceFilterHint; // Equipment type filter ("amp", "full-rig", "pedal", etc.)
    std::vector<ParameterDef> parameters;
    std::vector<EffectPresetDefinition> presets;
    std::vector<ExposedResource> exposedResources; // Generic resource slots surfaced to the UI
    // Legacy IDs that resolve to this effect (for preset backward-compatibility).
    // Populated by RegisterAlias() or set directly before calling Register().
    std::vector<std::string> aliases;
};

/**
 * Factory function for creating effect processors.
 */
using EffectFactory = std::function<std::unique_ptr<EffectProcessor>()>;

/**
 * Registry for effect types, one for the process, so every plugin instance shares it.
 *
 * Any thread may call it at any time: instances start on whichever threads a host loads them on,
 * and a composite is registered and unregistered while others play. Lookups take a shared lock,
 * for the length of a map lookup, so none of them belongs on the audio thread; what realtime code
 * needs is resolved beforehand and compared against GetGeneration(), which takes no lock. A type's
 * entry never changes once registered: registering it again replaces the entry, and whoever holds
 * the old one keeps it. Factories run unlocked, as a composite's creates the effects inside it.
 */
class EffectRegistry
{
  public:
    static EffectRegistry& Instance();

    // Registration
    void Register(const std::string& type, const EffectTypeInfo& info, EffectFactory factory);
    void Unregister(const std::string& type);

    // Resolve a type ID or legacy alias to the canonical type ID. Returns the input unchanged if not an alias.
    [[nodiscard]] std::string Resolve(const std::string& type) const;

    // Factory
    [[nodiscard]] std::unique_ptr<EffectProcessor> Create(const std::string& type) const;

    // Queries
    [[nodiscard]] std::vector<EffectTypeInfo> GetAllTypes() const;
    [[nodiscard]] std::vector<EffectTypeInfo> GetTypesByCategory(const std::string& category) const;
    [[nodiscard]] std::vector<std::string> GetCategories() const;
    [[nodiscard]] bool HasType(const std::string& type) const;
    [[nodiscard]] std::optional<EffectTypeInfo> GetTypeInfo(const std::string& type) const;

    /// The parameter `type` declares under `paramId`, or nullptr. Shares the type's entry rather
    /// than copying, so it allocates nothing and stays valid if the type is replaced or
    /// unregistered. `type` may be a canonical id or an alias.
    [[nodiscard]] std::shared_ptr<const ParameterDef> FindParameter(const std::string& type,
                                                                    const std::string& paramId) const;

    /// Counts Register and Unregister calls. Types come and go at run time (a composite is
    /// registered when it is saved), so anything that keeps what it looked up here, such as an
    /// automation slot's resolved address, compares this to know when to look again.
    [[nodiscard]] std::uint64_t GetGeneration() const
    {
        return mGeneration.load(std::memory_order_acquire);
    }

  private:
    EffectRegistry() = default;

    struct Entry
    {
        EffectTypeInfo info;
        EffectFactory factory;
    };

    /// The entry for a canonical id or an alias, or nullptr.
    [[nodiscard]] std::shared_ptr<const Entry> Find(const std::string& type) const;
    /// Every entry, in type order, to read once the lock is gone.
    [[nodiscard]] std::vector<std::shared_ptr<const Entry>> Entries() const;

    mutable std::shared_mutex mMutex; // guards the two maps, not the entries
    std::map<std::string, std::shared_ptr<const Entry>> mEntries;
    // Maps legacy/alias IDs → canonical type ID
    std::map<std::string, std::string> mAliases;
    std::atomic<std::uint64_t> mGeneration{0};
};

/**
 * Helper macro for effect registration.
 */
#define REGISTER_EFFECT(TypeClass, typeId, displayName, category, description, requiresResource)                       \
    namespace                                                                                                          \
    {                                                                                                                  \
    struct TypeClass##Registrar                                                                                        \
    {                                                                                                                  \
        TypeClass##Registrar()                                                                                         \
        {                                                                                                              \
            EffectTypeInfo info;                                                                                       \
            info.type = typeId;                                                                                        \
            info.displayName = displayName;                                                                            \
            info.category = category;                                                                                  \
            info.description = description;                                                                            \
            info.requiresResource = requiresResource;                                                                  \
            EffectRegistry::Instance().Register(typeId, info, []() { return std::make_unique<TypeClass>(); });         \
        }                                                                                                              \
    } g##TypeClass##Registrar;                                                                                         \
    }
} // namespace guitarfx
