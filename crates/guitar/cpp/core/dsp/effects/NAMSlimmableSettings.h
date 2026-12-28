#pragma once

#include "NAM/dsp.h"
#include "NAM/slimmable.h"
#include "dsp/FiniteCheck.h"

#include "config/AppConfig.generated.h"

#include <algorithm>
#include <cmath>

namespace guitarfx
{
constexpr double kNamSlimmableSizeDefault = settings::kAudioNamSlimmableSizeDefault;
constexpr double kNamSlimmableSizeMin = settings::kAudioNamSlimmableSizeMin;
constexpr double kNamSlimmableSizeMax = settings::kAudioNamSlimmableSizeMax;

inline double SanitizeNamSlimmableSize(double value)
{
    if (!IsFinite(value))
    {
        return kNamSlimmableSizeDefault;
    }

    return std::clamp(value, kNamSlimmableSizeMin, kNamSlimmableSizeMax);
}

// Slimmable size is owned per NAM node rather than by a process-wide global. A DAW
// loads every plugin instance into one process, so shared static storage would force
// one quality tier across every instance in the project. Each effect keeps its own
// value, delivered as node config by PluginController.
inline bool ApplyNamSlimmableSize(::nam::DSP* dsp, double size)
{
    if (!dsp)
    {
        return false;
    }

    auto* slimmable = dynamic_cast<::nam::SlimmableModel*>(dsp);

    if (!slimmable)
    {
        return false;
    }

    slimmable->SetSlimmableSize(SanitizeNamSlimmableSize(size));
    return true;
}
} // namespace guitarfx
