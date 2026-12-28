#pragma once

#include "dsp/BiquadDesign.h"
#include "dsp/EffectParamSpec.h"
#include "dsp/EffectProcessor.h"
#include "dsp/EffectRegistry.h"
#include "dsp/EffectGuids.h"
#include "dsp/FiniteCheck.h"
#include "dsp/effects/FactoryPresetSupport.h"
#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <span>
#include <string>
#include <string_view>
#include <vector>

namespace guitarfx
{
namespace parametric_eq
{
inline constexpr std::size_t kMinBands = 4;
inline constexpr std::size_t kMaxBands = 8;

/// The Bands setting's choices, in value order, and how many bands each plays.
inline constexpr std::array<const char*, 3> kBandCountLabels = {"4", "6", "8"};
inline constexpr std::array<std::size_t, 3> kBandCounts = {4, 6, 8};

// Each kind of band's filter types, in value order. Presets store the index: append only.
inline constexpr std::array<const char*, 3> kLowShapeLabels = {"Shelf", "Bell", "Low Cut"};
inline constexpr std::array<const char*, 3> kHighShapeLabels = {"Shelf", "Bell", "High Cut"};
inline constexpr std::array<const char*, 6> kTypeLabels = {"Bell",    "Low Shelf", "High Shelf",
                                                           "Low Cut", "High Cut",  "Notch"};

// Where a control means something: the extra bands with enough Bands, a gain on a bell or shelf.
inline constexpr std::array<int, 2> kSixBandsUp = {1, 2};
inline constexpr std::array<int, 1> kEightBands = {2};
inline constexpr std::array<int, 2> kShapesWithGain = {0, 1};
inline constexpr std::array<int, 3> kTypesWithGain = {0, 1, 2};

[[nodiscard]] consteval EffectParamSpec VisibleWhen(EffectParamSpec spec, const char* key, std::span<const int> values)
{
    spec.visibleKey = key;
    spec.visibleFor = values;
    return spec;
}

/// Every parameter. The first four bands keep the names and ranges they shipped with; the extra
/// ones cover the whole range and take any type.
inline constexpr std::array<EffectParamSpec, 31> kParams = {{
    {"bands", "Bands", 0.0, 0.0, 2.0, "enum", "Bands", false, 1.0, kBandCountLabels},
    VisibleWhen({"lowGain", "Low Gain", 0.0, -12.0, 12.0, "dB", "Low"}, "lowShape", kShapesWithGain),
    {"lowFreq", "Low Freq", 100.0, 20.0, 500.0, "Hz", "Low", false, 1.0},
    {"lowQ", "Low Q", 0.707, 0.1, 10.0, "amount", "Low"},
    {"lowMidGain", "Low-Mid Gain", 0.0, -12.0, 12.0, "dB", "Low Mid"},
    {"lowMidFreq", "Low-Mid Freq", 400.0, 100.0, 2000.0, "Hz", "Low Mid", false, 1.0},
    {"lowMidQ", "Low-Mid Q", 1.0, 0.1, 10.0, "amount", "Low Mid"},
    {"highMidGain", "High-Mid Gain", 0.0, -12.0, 12.0, "dB", "High Mid"},
    {"highMidFreq", "High-Mid Freq", 2000.0, 500.0, 8000.0, "Hz", "High Mid", false, 1.0},
    {"highMidQ", "High-Mid Q", 1.0, 0.1, 10.0, "amount", "High Mid"},
    VisibleWhen({"highGain", "High Gain", 0.0, -12.0, 12.0, "dB", "High"}, "highShape", kShapesWithGain),
    {"highFreq", "High Freq", 8000.0, 2000.0, 16000.0, "Hz", "High", false, 1.0},
    {"highQ", "High Q", 0.707, 0.1, 10.0, "amount", "High"},
    {"lowShape", "Low Shape", 0.0, 0.0, 2.0, "enum", "Low", false, 1.0, kLowShapeLabels},
    {"highShape", "High Shape", 0.0, 0.0, 2.0, "enum", "High", false, 1.0, kHighShapeLabels},
    VisibleWhen({"band5Gain", "Band 5 Gain", 0.0, -12.0, 12.0, "dB", "Band 5"}, "band5Type", kTypesWithGain),
    VisibleWhen(LogTaper({"band5Freq", "Band 5 Freq", 200.0, 20.0, 20000.0, "Hz", "Band 5", false, 1.0}), "bands",
                kSixBandsUp),
    VisibleWhen(LogTaper({"band5Q", "Band 5 Q", 1.0, 0.1, 10.0, "amount", "Band 5"}), "bands", kSixBandsUp),
    VisibleWhen({"band5Type", "Band 5 Type", 0.0, 0.0, 5.0, "enum", "Band 5", false, 1.0, kTypeLabels}, "bands",
                kSixBandsUp),
    VisibleWhen({"band6Gain", "Band 6 Gain", 0.0, -12.0, 12.0, "dB", "Band 6"}, "band6Type", kTypesWithGain),
    VisibleWhen(LogTaper({"band6Freq", "Band 6 Freq", 1000.0, 20.0, 20000.0, "Hz", "Band 6", false, 1.0}), "bands",
                kSixBandsUp),
    VisibleWhen(LogTaper({"band6Q", "Band 6 Q", 1.0, 0.1, 10.0, "amount", "Band 6"}), "bands", kSixBandsUp),
    VisibleWhen({"band6Type", "Band 6 Type", 0.0, 0.0, 5.0, "enum", "Band 6", false, 1.0, kTypeLabels}, "bands",
                kSixBandsUp),
    VisibleWhen({"band7Gain", "Band 7 Gain", 0.0, -12.0, 12.0, "dB", "Band 7"}, "band7Type", kTypesWithGain),
    VisibleWhen(LogTaper({"band7Freq", "Band 7 Freq", 4000.0, 20.0, 20000.0, "Hz", "Band 7", false, 1.0}), "bands",
                kEightBands),
    VisibleWhen(LogTaper({"band7Q", "Band 7 Q", 1.0, 0.1, 10.0, "amount", "Band 7"}), "bands", kEightBands),
    VisibleWhen({"band7Type", "Band 7 Type", 0.0, 0.0, 5.0, "enum", "Band 7", false, 1.0, kTypeLabels}, "bands",
                kEightBands),
    VisibleWhen({"band8Gain", "Band 8 Gain", 0.0, -12.0, 12.0, "dB", "Band 8"}, "band8Type", kTypesWithGain),
    VisibleWhen(LogTaper({"band8Freq", "Band 8 Freq", 12000.0, 20.0, 20000.0, "Hz", "Band 8", false, 1.0}), "bands",
                kEightBands),
    VisibleWhen(LogTaper({"band8Q", "Band 8 Q", 1.0, 0.1, 10.0, "amount", "Band 8"}), "bands", kEightBands),
    VisibleWhen({"band8Type", "Band 8 Type", 0.0, 0.0, 5.0, "enum", "Band 8", false, 1.0, kTypeLabels}, "bands",
                kEightBands),
}};

enum class BandType
{
    Bell,
    LowShelf,
    HighShelf,
    LowCut,
    HighCut,
    Notch
};

inline constexpr std::array<BandType, 3> kLowShapes = {BandType::LowShelf, BandType::Bell, BandType::LowCut};
inline constexpr std::array<BandType, 1> kMidTypes = {BandType::Bell};
inline constexpr std::array<BandType, 3> kHighShapes = {BandType::HighShelf, BandType::Bell, BandType::HighCut};
inline constexpr std::array<BandType, 6> kExtraTypes = {BandType::Bell,   BandType::LowShelf, BandType::HighShelf,
                                                        BandType::LowCut, BandType::HighCut,  BandType::Notch};

/// The picture beside a type where one is picked: its curve.
[[nodiscard]] constexpr const char* TypeIcon(BandType type) noexcept
{
    switch (type)
    {
    case BandType::LowShelf:
        return "eq-low-shelf";
    case BandType::HighShelf:
        return "eq-high-shelf";
    case BandType::LowCut:
        return "eq-low-cut";
    case BandType::HighCut:
        return "eq-high-cut";
    case BandType::Notch:
        return "eq-notch";
    case BandType::Bell:
        break;
    }

    return "eq-bell";
}

/// Where a band's settings are in kParams, and the filters its type picks from. `type` is
/// kParams.size() for a band that has only the one.
struct BandLayout
{
    std::size_t gain;
    std::size_t freq;
    std::size_t q;
    std::size_t type;
    std::span<const BandType> types;
};

[[nodiscard]] consteval BandLayout Layout(std::string_view gain, std::string_view freq, std::string_view q,
                                          std::string_view type, std::span<const BandType> types)
{
    const BandLayout layout = {FindParamSpec(kParams, gain), FindParamSpec(kParams, freq), FindParamSpec(kParams, q),
                               FindParamSpec(kParams, type), types};

    if (layout.gain == kParams.size() || layout.freq == kParams.size() || layout.q == kParams.size() ||
        (layout.type == kParams.size()) != type.empty())
    {
        throw "a band names a parameter that is not in kParams";
    }

    return layout;
}

inline constexpr std::array<BandLayout, kMaxBands> kBands = {{
    Layout("lowGain", "lowFreq", "lowQ", "lowShape", kLowShapes),
    Layout("lowMidGain", "lowMidFreq", "lowMidQ", "", kMidTypes),
    Layout("highMidGain", "highMidFreq", "highMidQ", "", kMidTypes),
    Layout("highGain", "highFreq", "highQ", "highShape", kHighShapes),
    Layout("band5Gain", "band5Freq", "band5Q", "band5Type", kExtraTypes),
    Layout("band6Gain", "band6Freq", "band6Q", "band6Type", kExtraTypes),
    Layout("band7Gain", "band7Freq", "band7Q", "band7Type", kExtraTypes),
    Layout("band8Gain", "band8Freq", "band8Q", "band8Type", kExtraTypes),
}};

inline constexpr std::size_t kBandsParam = FindParamSpec(kParams, "bands");

/// `value` as the effect holds it: inside the range, a choice on its index, and the default for a
/// value that is not a number. A frequency keeps its fraction; its step is only the knob's.
[[nodiscard]] inline double HeldValue(const EffectParamSpec& spec, double value) noexcept
{
    if (!IsFinite(value))
    {
        return spec.defaultValue;
    }

    return spec.labels.empty() ? std::clamp(value, spec.minValue, spec.maxValue) : NormaliseParamValue(spec, value);
}
} // namespace parametric_eq

/**
 * Parametric equalizer: four, six or eight second-order (biquad) bands in series, in Direct Form I.
 *
 * Band layout:
 *   [0] Low       shelf, bell or low cut, 20-500 Hz
 *   [1] Low-mid   bell, 100-2000 Hz
 *   [2] High-mid  bell, 500-8000 Hz
 *   [3] High      shelf, bell or high cut, 2000-16000 Hz
 *   [4]-[7]       bell, either shelf, either cut or notch, 20-20000 Hz; they play only while
 *                 Bands is 6 or 8, and keep their settings while it is not
 *
 * The filters are BiquadDesign.h's. A shelf's Q is its slope (0.707 = maximally flat, more adds a
 * bump at the corner), and a cut's its resonance (0.707 = Butterworth, 12 dB per octave).
 *
 * The filters run in double precision: a cut at 20 Hz has its poles so near z = 1 that single
 * precision misplaces them and leaves rounding noise under the note.
 */
class ParametricEQEffect : public EffectProcessor
{
  public:
    ParametricEQEffect()
    {
        DesignAll();
    }

    /// Each channel runs on its own state from the same settings (EffectProcessor::KeepsChannelsSeparate).
    [[nodiscard]] bool KeepsChannelsSeparate() const override
    {
        return true;
    }

    /// Identical sides in, identical sides out, whatever the settings (EffectProcessor::CanWiden).
    [[nodiscard]] bool CanWiden() const override
    {
        return false;
    }

    void Prepare(double sampleRate, int maxBlockSize) override
    {
        if (!ValidatePrepare(sampleRate, maxBlockSize))
        {
            return;
        }

        mSampleRate = sampleRate;
        mMaxBlockSize = maxBlockSize;
        DesignAll();
        Reset();
    }

    // Zeros all filter state. Called after a discontinuity (e.g. transport stop) to prevent
    // stale state from producing clicks or tails on the next play.
    void Reset() override
    {
        for (auto& band : mBands)
        {
            ResetBandState(band);
        }
    }

    // Stability guard: if a band's output is non-finite (overflow from an extreme input), its
    // state is zeroed and the dry sample passed on rather than corrupting the stream.
    void Process(float** inputs, float** outputs, int numSamples) override
    {
        for (int i = 0; i < numSamples; ++i)
        {
            // Sanitised once here, not once per band: after the first band the sample is
            // that band's output, which the finiteness check below has already vetted.
            double sampleL = SanitizeSample(inputs[0] ? inputs[0][i] : 0.0f);
            double sampleR = SanitizeSample(inputs[1] ? inputs[1][i] : 0.0f);

            for (std::size_t index = 0; index < mActiveBands; ++index)
            {
                auto& band = mBands[index];

                // The state holds nothing but finite values already (a reset writes zeros, and
                // every value stored is either the sanitised input or a checked output), so it
                // is not re-checked here: MSVC compiles each std::isfinite into a call, and those
                // were once most of this effect's cost.
                sampleL = ProcessChannel(band, band.left, sampleL);
                sampleR = ProcessChannel(band, band.right, sampleR);
            }

            if (outputs[0])
            {
                outputs[0][i] = static_cast<float>(sampleL);
            }

            if (outputs[1])
            {
                outputs[1][i] = static_cast<float>(sampleR);
            }
        }
    }

    void SetParam(const std::string& key, double value) override
    {
        const std::size_t param = FindParamSpec(parametric_eq::kParams, key);

        if (param == parametric_eq::kParams.size())
        {
            return;
        }

        mValues[param] = parametric_eq::HeldValue(parametric_eq::kParams[param], value);

        if (param == parametric_eq::kBandsParam)
        {
            const std::size_t active = parametric_eq::kBandCounts[static_cast<std::size_t>(mValues[param])];

            // A band that comes back starts clean, not on what it heard before it left.
            for (std::size_t index = mActiveBands; index < active; ++index)
            {
                ResetBandState(mBands[index]);
            }

            mActiveBands = active;
            return;
        }

        for (std::size_t index = 0; index < parametric_eq::kBands.size(); ++index)
        {
            const auto& layout = parametric_eq::kBands[index];

            if (param == layout.gain || param == layout.freq || param == layout.q || param == layout.type)
            {
                Design(index);
            }
        }
    }

    void SetConfig(const std::string&, const std::string&) override
    {
    }

    [[nodiscard]] double GetParam(const std::string& key) const override
    {
        const std::size_t param = FindParamSpec(parametric_eq::kParams, key);
        return param < parametric_eq::kParams.size() ? mValues[param] : 0.0;
    }

    [[nodiscard]] std::string GetType() const override
    {
        return "eq_parametric";
    }

    [[nodiscard]] std::string GetCategory() const override
    {
        return "eq";
    }

    /// The curve the bands make, from the coefficients they play with: the plots draw what is
    /// heard, at the rate the effect was prepared at (the analysis prepares at 48 kHz).
    [[nodiscard]] bool GetFrequencyResponse(std::span<const double> frequenciesHz,
                                            std::span<double> magnitudesDb) const override
    {
        if (frequenciesHz.size() != magnitudesDb.size())
        {
            return false;
        }

        const auto sections = PlayingSections();

        for (std::size_t i = 0; i < frequenciesHz.size(); ++i)
        {
            magnitudesDb[i] = biquad::CascadeMagnitudeDb(sections, frequenciesHz[i], mSampleRate);
        }

        return true;
    }

    [[nodiscard]] std::vector<std::vector<double>> GetBandResponses(
        std::span<const double> frequenciesHz) const override
    {
        std::vector<std::vector<double>> curves;

        for (const auto& section : PlayingSections())
        {
            auto& curve = curves.emplace_back(frequenciesHz.size());

            for (std::size_t i = 0; i < frequenciesHz.size(); ++i)
            {
                curve[i] = biquad::CascadeMagnitudeDb(std::array{section}, frequenciesHz[i], mSampleRate);
            }
        }

        return curves;
    }

  private:
    /// One channel's last two inputs and outputs of a band.
    struct History
    {
        double in1 = 0.0;
        double in2 = 0.0;
        double out1 = 0.0;
        double out2 = 0.0;
    };

    struct Band
    {
        BiquadCoefficients filter;
        History left;
        History right;
    };

    static double ProcessChannel(Band& band, History& history, double input) noexcept
    {
        const auto& c = band.filter;
        double output =
            c.b0 * input + c.b1 * history.in1 + c.b2 * history.in2 - c.a1 * history.out1 - c.a2 * history.out2;

        // As a float, which is what the chain carries: a double can hold more than one can.
        if (!IsFinite(static_cast<float>(output)))
        {
            ResetBandState(band);
            output = input;
        }

        history.in2 = history.in1;
        history.in1 = input;
        history.out2 = history.out1;
        history.out1 = output;
        return output;
    }

    static void ResetBandState(Band& band) noexcept
    {
        band.left = {};
        band.right = {};
    }

    static float SanitizeSample(float sample) noexcept
    {
        return IsFinite(sample) ? sample : 0.0f;
    }

    /// The bands that play, as the sections Process applies.
    [[nodiscard]] std::vector<BiquadCoefficients> PlayingSections() const
    {
        std::vector<BiquadCoefficients> sections;

        for (std::size_t index = 0; index < mActiveBands; ++index)
        {
            sections.push_back(mBands[index].filter);
        }

        return sections;
    }

    void DesignAll()
    {
        for (std::size_t index = 0; index < mBands.size(); ++index)
        {
            Design(index);
        }
    }

    // Sets the band's filter from its settings, and leaves its state alone. Direct Form I state is
    // past input and output samples, which stay true whatever the coefficients are, and every type
    // here is stable, so a live change moves the filter without a click. Zeroing the state would
    // be the discontinuity.
    void Design(std::size_t index)
    {
        using parametric_eq::BandType;
        const auto& layout = parametric_eq::kBands[index];
        const double gainDb = mValues[layout.gain];
        const double freq = mValues[layout.freq];
        const double q = mValues[layout.q];
        const bool flat = std::abs(gainDb) < 0.001; // inaudible: the band passes the sound through
        const auto type =
            layout.types[layout.type < mValues.size() ? static_cast<std::size_t>(mValues[layout.type]) : 0];
        auto& filter = mBands[index].filter;

        switch (type)
        {
        case BandType::Bell:
            filter = flat ? BiquadCoefficients{} : biquad::Peaking(freq, q, gainDb, mSampleRate);
            break;
        case BandType::LowShelf:
            filter = flat ? BiquadCoefficients{} : biquad::LowShelf(freq, q, gainDb, mSampleRate);
            break;
        case BandType::HighShelf:
            filter = flat ? BiquadCoefficients{} : biquad::HighShelf(freq, q, gainDb, mSampleRate);
            break;
        case BandType::LowCut:
            filter = biquad::HighPass(freq, q, mSampleRate);
            break;
        case BandType::HighCut:
            filter = biquad::LowPass(freq, q, mSampleRate);
            break;
        case BandType::Notch:
            filter = biquad::Notch(freq, q, mSampleRate);
            break;
        }
    }

    std::array<double, parametric_eq::kParams.size()> mValues = DefaultParamValues(parametric_eq::kParams);
    std::array<Band, parametric_eq::kMaxBands> mBands;
    std::size_t mActiveBands = parametric_eq::kMinBands;
};

namespace parametric_eq
{
/// Starting curves for the usual jobs: before an amp to shape what it distorts, or after it
/// (and its cab) to clean up what it made. Every band is set, so no curve leaves another's
/// bands behind. Keep ids stable once shipped; the UIs list them.
[[nodiscard]] inline std::vector<EffectPresetDefinition> FactoryPresets(const std::vector<ParameterDef>& params)
{
    const factory_presets::Builder b(params, {});

    return {
        b.Defaults("flat", "Flat"),
        b.Make("mud-cut", "Mud Cut", {{"lowMidGain", -4.0}, {"lowMidFreq", 300.0}, {"lowMidQ", 1.2}}),
        b.Make("fizz-tamer", "Fizz Tamer",
               {{"highMidGain", -4.0},
                {"highMidFreq", 6000.0},
                {"highMidQ", 2.0},
                {"highGain", -5.0},
                {"highFreq", 9000.0}}),
        b.Make("mid-hump", "Mid Hump",
               {{"lowGain", -3.0},
                {"lowFreq", 120.0},
                {"lowMidGain", 5.0},
                {"lowMidFreq", 720.0},
                {"lowMidQ", 0.8},
                {"highGain", -2.0},
                {"highFreq", 6000.0}}),
        b.Make("scoop", "Scoop",
               {{"lowGain", 2.0},
                {"lowMidGain", -5.0},
                {"lowMidFreq", 500.0},
                {"lowMidQ", 0.7},
                {"highGain", 2.0},
                {"highFreq", 4000.0}}),
        b.Make("presence-lift", "Presence Lift",
               {{"highMidGain", 3.0}, {"highMidFreq", 3000.0}, {"highGain", 2.0}, {"highFreq", 8000.0}}),
        b.Make("tight-low-end", "Tight Low End",
               {{"lowGain", -6.0}, {"lowFreq", 150.0}, {"lowMidGain", 1.5}, {"lowMidFreq", 900.0}, {"lowMidQ", 0.8}}),
        b.Make("glassy-clean", "Glassy Clean",
               {{"lowMidGain", -2.0},
                {"lowMidFreq", 250.0},
                {"highMidGain", 2.0},
                {"highMidFreq", 2500.0},
                {"highMidQ", 0.8},
                {"highGain", 4.0},
                {"highFreq", 6000.0}}),
    };
}
} // namespace parametric_eq

inline void RegisterParametricEQEffect()
{
    EffectTypeInfo info;
    info.type = EffectGuids::kEqParametric;
    info.aliases = {"eq_parametric"};
    info.displayName = "Parametric EQ";
    info.category = "eq";
    info.description = "4 to 8-band parametric equalizer with low and high cuts";
    info.requiresResource = false;
    info.parameters = BuildParameterDefs(parametric_eq::kParams);
    info.presets = parametric_eq::FactoryPresets(info.parameters);

    // How many bands is a list of numbers; a band's type is picked by the look of its curve.
    info.parameters[parametric_eq::kBandsParam].control = "dropdown";

    for (const auto& band : parametric_eq::kBands)
    {
        if (band.type == parametric_eq::kParams.size())
        {
            continue;
        }

        auto& parameter = info.parameters[band.type];
        parameter.control = "picker";

        for (const auto type : band.types)
        {
            parameter.labelInfo.push_back({"", "", parametric_eq::TypeIcon(type), ""});
        }
    }

    EffectRegistry::Instance().Register(info.type, info, []() { return std::make_unique<ParametricEQEffect>(); });
}
} // namespace guitarfx
