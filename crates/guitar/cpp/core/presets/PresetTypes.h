#pragma once

#include "dsp/EffectGuids.h"
#include <filesystem>
#include <map>
#include <optional>
#include <string>
#include <vector>

namespace guitarfx
{
/**
 * Reference to a resource (NAM model, IR, etc.)
 *
 * Resources can be referenced in three ways:
 * 1. Library resource: resourceType + resourceId for pre-defined resources
 * 2. Custom file: filePath for user-provided files
 * 3. Embedded: embeddedId for portable preset sharing
 */
struct ResourceRef
{
    std::string resourceType;                 // "nam", "ir", etc.
    std::string resourceId;                   // Library ID (e.g., "plexi-bright")
    std::filesystem::path filePath;           // Direct file path
    std::string embeddedId;                   // References EmbeddedResource.id
    std::string parameterId;                  // Mapped parameter identifier (e.g., "gain", "warp")
    std::optional<double> parameterValue;     // Captured parameter value for blending
    std::map<std::string, double> parameters; // Multi-parameter mappings for blends
    std::optional<double> levelTrimDb; // Blend model: level trim (dB), filled from its definition, never serialized
    std::map<std::string, std::string> metadata; // Transient library metadata, not serialized into presets

    /// What the library said about this resource when the preset or project was last saved:
    /// "name", "provider", "providerKey", "toneId", "modelId", "contentHash", "hash",
    /// "creatorName", "category" (ResourceSources.h). Serialized, and kept as read while the
    /// library lacks the resource, so a project opened where the file has gone can still name it,
    /// find another copy, or fetch it from its provider again.
    std::map<std::string, std::string> source;

    [[nodiscard]] bool IsLibraryRef() const
    {
        return !resourceType.empty() && !resourceId.empty();
    }

    [[nodiscard]] bool IsFilePath() const
    {
        return !filePath.empty();
    }

    [[nodiscard]] bool IsEmbedded() const
    {
        return !embeddedId.empty();
    }

    [[nodiscard]] bool IsValid() const
    {
        return IsLibraryRef() || IsFilePath() || IsEmbedded();
    }

    bool operator==(const ResourceRef&) const = default;
};

/**
 * Embedded resource for portable preset sharing.
 * Only needed when sharing presets with custom files.
 */
struct EmbeddedResource
{
    std::string id;                     // Reference ID within this preset
    std::string type;                   // "nam", "ir", etc.
    std::string name;                   // Display name
    std::string hash;                   // SHA-256 for verification
    std::string data;                   // Base64-encoded file data (optional)
    std::filesystem::path originalPath; // Original file path
};

/**
 * A node in the signal graph.
 */
struct GraphNode
{
    std::string id;       // Unique node ID within this graph
    std::string type;     // Effect type (e.g., "amp_nam", "ir_cab", "eq_parametric")
    std::string category; // UI grouping: "amp", "cab", "eq", "dynamics", etc.
    std::string label;    // Optional display name override
    bool enabled = true;  // Bypass toggle

    std::map<std::string, double> params;      // Numeric parameters
    std::map<std::string, std::string> config; // String config

    std::vector<ResourceRef> resources; // For effects needing multiple external files

    // Name the user gave the node; empty shows the automatic name. Last, so positional
    // initialisers written before it still line up.
    std::string title;

    // How the node takes a stereo input (see SignalGraphExecutor, "Channel layout"). Empty
    // follows whatever arrives; kChannelModeMono* fold a stereo input to one channel (summed, or
    // the left or right alone), run it mono, and put out mono, which is how one amp hears a stereo
    // effect placed in front of it. After it the chain is mono again, until something widens it.
    std::string channelMode;

    bool operator==(const GraphNode&) const = default;
};

inline constexpr const char* kChannelModeMono = "mono";
inline constexpr const char* kChannelModeMonoLeft = "monoLeft";
inline constexpr const char* kChannelModeMonoRight = "monoRight";

/**
 * An edge connecting two nodes in the signal graph.
 */
struct GraphEdge
{
    std::string from;  // Source node ID
    std::string to;    // Destination node ID
    int fromPort = 0;  // Output port index (for splitters)
    int toPort = 0;    // Input port index (for mixers)
    double gain = 1.0; // Edge gain multiplier

    bool operator==(const GraphEdge&) const = default;
};

/**
 * Signal graph containing nodes and edges.
 */
struct SignalGraph
{
    std::vector<GraphNode> nodes;
    std::vector<GraphEdge> edges;

    [[nodiscard]] const GraphNode* FindNode(const std::string& id) const
    {
        for (const auto& node : nodes)
        {
            if (node.id == id)
            {
                return &node;
            }
        }

        return nullptr;
    }

    [[nodiscard]] GraphNode* FindNode(const std::string& id)
    {
        for (auto& node : nodes)
        {
            if (node.id == id)
            {
                return &node;
            }
        }

        return nullptr;
    }

    bool operator==(const SignalGraph&) const = default;
};

struct PresetScene
{
    std::string id;
    std::string title;
    SignalGraph graph;
};

/**
 * Global settings for the preset.
 */
struct GlobalSettings
{
    double inputTrim = 0.0;    // Input gain in dB
    double outputTrim = 0.0;   // Output trim in dB
    double outputVolume = 1.0; // Output volume (0.0-1.0 linear)
    int transpose = 0;         // Pitch shift in semitones (-36..+12)
};

/**
 * Global signal chain configuration.
 * Developer-only: defines global effects applied before and after preset processing.
 *
 * Signal flow:
 *   Input → [Pre-chain: Tuner tap → Noise Gate → Transpose] →
 *   [Preset Mixer] → [Post-chain: EQ → Doubler] → Output
 */
struct GlobalSignalChainConfig
{
    // Signal graph definitions for global pre/post chains (preferred over legacy param blocks)
    SignalGraph preChainGraph;
    SignalGraph postChainGraph;

    // Input stage settings
    double inputGain = 0.0; // dB
    bool monoMode = false;
    int inputChannel = 0;  // which input mono takes: 0 = input 1, 1 = input 2, 2 = both summed
    bool dualMono = false; // a stereo input processed as two mono chains, nothing crossing sides

    // Output stage settings
    double outputGain = 0.0; // dB (master volume)
    bool limiterEnabled = false;

    /**
     * Build a SignalGraph for the pre-chain (input → pickup match → gate → transpose → output).
     */
    [[nodiscard]] SignalGraph BuildPreChainGraph() const;

    /**
     * Build a SignalGraph for the post-chain (input → eq → doubler → output).
     */
    [[nodiscard]] SignalGraph BuildPostChainGraph() const;

    /**
     * Build default graphs for the global pre/post chain.
     */
    [[nodiscard]] static SignalGraph BuildDefaultPreChainGraph();
    [[nodiscard]] static SignalGraph BuildDefaultPostChainGraph();

    /// The pre-chain's Pickup Match node, "global_pickup": bypassed, at the effect's defaults.
    /// It sits straight after the input, so everything after it hears the converted pickup.
    [[nodiscard]] static GraphNode BuildPickupMatchNode();

    /**
     * Create default global chain configuration.
     */
    [[nodiscard]] static GlobalSignalChainConfig CreateDefault();

    /// Value equality over every configuration field. Used to skip redundant
    /// global-chain rebuilds, which are expensive and must not run under the DSP lock.
    bool operator==(const GlobalSignalChainConfig&) const = default;
};

/**
 * Maps a user-facing parameter to an inner node parameter within a composite effect.
 */
struct ExposedParameter
{
    std::string paramId;      // User-facing parameter ID (e.g., "drive")
    std::string displayName;  // Label shown in UI
    std::string nodeId;       // Target node ID within the inner graph
    std::string nodeParamKey; // Parameter key on the target node

    double minValue = 0.0;        // Override min range
    double maxValue = 1.0;        // Override max range
    double defaultValue = 0.0;    // Override default value
    std::string unit;             // Display unit (e.g., "dB", "Hz", "ms")
    std::string curve = "linear"; // Mapping curve: "linear", "log", "exp"
};

/**
 * Maps a user-facing resource selector to an inner node resource slot
 * within a composite effect.
 */
struct ExposedResource
{
    std::string resourceId;      // User-facing resource key (e.g., "ampModel", "cabIr")
    std::string displayName;     // Label shown in UI
    std::string nodeId;          // Target node ID within the inner graph
    std::string resourceType;    // Expected resource type (e.g., "nam", "ir")
    int resourceIndex = 0;       // Target resource slot on the inner node
    bool allowBrowseFile = true; // Whether custom file browsing is allowed

    // Optional resource parameter mapping (used by some resource-driven systems)
    std::string parameterId;
    std::optional<double> parameterValue;
};

/**
 * Composite effect metadata attached to a Preset when it is being authored as a
 * composite effect (embeddable as a single `composite:<id>` node in other chains).
 */
struct CompositeSpec
{
    std::string effectCategory = "channel";        // Category in the FX Browser
    std::vector<ExposedParameter> exposedParams;   // Parameters surfaced on the composite node
    std::vector<ExposedResource> exposedResources; // Resource slots surfaced on the composite node
};

/**
 * Preset data model with flexible signal graph.
 */
struct Preset
{
    // Metadata
    std::string id;
    std::string name;
    std::string author;
    std::string category;
    std::string description;
    int version = 2;
    std::string createdAt;
    std::string modifiedAt;
    std::vector<std::string> tags;

    // Design metadata
    std::optional<double> designedPeakInputDbfs; // Peak input level (dBFS) during design

    // Settings
    GlobalSettings global;
    std::optional<GlobalSignalChainConfig> globalSignalChain;

    // Signal graph
    SignalGraph graph;
    std::vector<PresetScene> scenes;

    // Embedded resources (optional, for sharing)
    std::vector<EmbeddedResource> embeddedResources;

    // Present when this preset represents a composite effect being edited.
    std::optional<CompositeSpec> composite;
};

/**
 * Defines a composite effect — a reusable mini signal path that appears
 * as a single node in the parent graph. Contains an inner graph of effects
 * with only selected parameters exposed to the user.
 */
struct CompositeEffectDefinition
{
    std::string id;                // Unique identifier (e.g., "composite-vintage-marshall")
    std::string name;              // Display name
    std::string category;          // Effect category for UI grouping (e.g., "channel", "amp")
    std::string description;       // User-facing description
    std::string author;            // Creator name
    std::vector<std::string> tags; // Searchable tags
    int version = 1;               // Definition schema version

    SignalGraph innerGraph;                        // The mini signal graph of inner effects
    std::vector<ExposedParameter> exposedParams;   // Parameters surfaced to the user
    std::vector<ExposedResource> exposedResources; // Resources surfaced to the user

    // Optional layout JSON stored as a string (parsed by UI)
    std::string layoutJson;

    std::string createdAt;  // ISO 8601 timestamp
    std::string modifiedAt; // Last modification timestamp

    /**
     * Get the effect type ID used to register this composite with the EffectRegistry.
     * Format: "composite:{id}"
     */
    [[nodiscard]] std::string GetEffectTypeId() const
    {
        return "composite:" + id;
    }

    /**
     * Check if this definition has a valid inner graph.
     */
    [[nodiscard]] bool IsValid() const
    {
        return !id.empty() && !name.empty() && !innerGraph.nodes.empty();
    }
};

// Reserved node types for routing
constexpr const char* kNodeTypeInput = "input";
constexpr const char* kNodeTypeOutput = "output";
constexpr const char* kNodeTypeSplitter = EffectGuids::kSplitter;
constexpr const char* kNodeTypeMixer = EffectGuids::kMixer;
constexpr const char* kNodeTypeCompositePrefix = "composite:";

// The one parameter the Input and Output boundary nodes carry: a trim in dB, summed with
// the global trim by SignalGraphExecutor. Routing nodes are not EffectRegistry types, so
// nothing else declares a range for it — anything mapping a normalized value onto the
// trim (automation) takes it from here. The UI draws the same knob from the matching
// definition in `ROUTING_NODE_EFFECTS` (core/ui/ts/presetV2.ts); keep the two in step.
constexpr const char* kBoundaryGainParam = "gainDb";
constexpr double kBoundaryGainMinDb = -24.0;
constexpr double kBoundaryGainMaxDb = 24.0;

/**
 * Ensure preset graph has canonical input/output boundary nodes
 * with built-in gain parameters.
 */
void EnsurePresetBoundaryGainNodes(SignalGraph& graph);

/**
 * Folds any legacy parameter spellings a stored node carries onto the id its effect type
 * declares (see ParameterDef::aliases), so the node holds one key per parameter.
 *
 * Two spellings of one parameter in the same map is not a harmless duplicate: node params
 * are applied to the processor in map order, so whichever key sorts later wins regardless
 * of which one the user actually set.
 */
void CanonicalizeNodeParams(GraphNode& node);

/**
 * Brings a stored node's params up to date with its effect's current design, where that
 * design changed what a stored value means. Every preset, composite and global chain node is
 * read through here, so an old preset sounds as it did. A node written since needs nothing
 * and is left alone, and so is one already brought up to date.
 *
 * Today that is the drive pedals: a node from before their Model switch is put on the first
 * model with the Level that keeps it as loud as it was (see DriveLegacyMigration.h). And the Heavy
 * American: a node from before its rebuild gets the Output that keeps it as loud as it was (see
 * BuiltinAmpLegacyMigration.h). And the Auto-Wah, folded into the Wah: its node is given the wah's
 * parameters, on the Envelope control, with the sweep and level the old filter actually had (see
 * WahLegacyMigration.h). And Pitch Shift and Octave: a node from before their Low Latency default
 * stays on High Quality (see PitchEngineLegacyMigration.h).
 */
void MigrateLegacyNodeParams(GraphNode& node);

void NormalizePresetScenes(Preset& preset);
[[nodiscard]] PresetScene* FindPresetScene(Preset& preset, const std::string& sceneId);
[[nodiscard]] const PresetScene* FindPresetScene(const Preset& preset, const std::string& sceneId);
[[nodiscard]] std::string GetDefaultPresetSceneId(const Preset& preset);
[[nodiscard]] bool SetPresetActiveScene(Preset& preset, const std::string& sceneId,
                                        std::string* resolvedSceneId = nullptr);
void SyncPresetSceneFromGraph(Preset& preset, const std::string& sceneId);

/**
 * Calls fn(graph) for every graph a preset carries: its working graph, each scene's, and the
 * global chain it saved. Anything asking what a preset refers to walks all of them, since a
 * scene past the first can name a model or blend the working graph does not.
 */
template <typename Fn> void ForEachPresetGraph(const Preset& preset, Fn&& fn)
{
    fn(preset.graph);

    for (const auto& scene : preset.scenes)
    {
        fn(scene.graph);
    }

    if (preset.globalSignalChain)
    {
        fn(preset.globalSignalChain->preChainGraph);
        fn(preset.globalSignalChain->postChainGraph);
    }
}

template <typename Fn> void ForEachPresetGraph(Preset& preset, Fn&& fn)
{
    fn(preset.graph);

    for (auto& scene : preset.scenes)
    {
        fn(scene.graph);
    }

    if (preset.globalSignalChain)
    {
        fn(preset.globalSignalChain->preChainGraph);
        fn(preset.globalSignalChain->postChainGraph);
    }
}

inline void EnsurePresetBoundaryGainNodes(Preset& preset)
{
    EnsurePresetBoundaryGainNodes(preset.graph);

    for (auto& scene : preset.scenes)
    {
        EnsurePresetBoundaryGainNodes(scene.graph);
    }
}
} // namespace guitarfx
