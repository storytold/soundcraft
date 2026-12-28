#include "dsp/EffectRegistry.h"
#include "dsp/EffectProcessor.h"

#include <mutex>
#include <utility>

namespace guitarfx
{
EffectRegistry& EffectRegistry::Instance()
{
    static EffectRegistry instance;
    return instance;
}

void EffectRegistry::Register(const std::string& type, const EffectTypeInfo& info, EffectFactory factory)
{
    // Swapped with the entry it replaces, which is then destroyed after the lock is released.
    std::shared_ptr<const Entry> entry = std::make_shared<const Entry>(Entry{info, std::move(factory)});
    const std::lock_guard<std::shared_mutex> lock(mMutex);
    mEntries[type].swap(entry);

    for (const auto& alias : info.aliases)
    {
        mAliases[alias] = type;
    }

    mGeneration.fetch_add(1, std::memory_order_acq_rel);
}

void EffectRegistry::Unregister(const std::string& type)
{
    std::shared_ptr<const Entry> removed; // destroyed after the lock is released
    const std::lock_guard<std::shared_mutex> lock(mMutex);

    // Remove any aliases that pointed to this type
    std::erase_if(mAliases, [&type](const auto& alias) { return alias.second == type; });

    if (const auto it = mEntries.find(type); it != mEntries.end())
    {
        removed = std::move(it->second);
        mEntries.erase(it);
    }

    mGeneration.fetch_add(1, std::memory_order_acq_rel);
}

std::shared_ptr<const EffectRegistry::Entry> EffectRegistry::Find(const std::string& type) const
{
    const std::shared_lock<std::shared_mutex> lock(mMutex);
    const auto alias = mAliases.find(type);
    const auto it = mEntries.find(alias != mAliases.end() ? alias->second : type);
    return it != mEntries.end() ? it->second : nullptr;
}

std::vector<std::shared_ptr<const EffectRegistry::Entry>> EffectRegistry::Entries() const
{
    std::vector<std::shared_ptr<const Entry>> entries;
    const std::shared_lock<std::shared_mutex> lock(mMutex);
    entries.reserve(mEntries.size());

    for (const auto& [type, entry] : mEntries)
    {
        entries.push_back(entry);
    }

    return entries;
}

std::string EffectRegistry::Resolve(const std::string& type) const
{
    const std::shared_lock<std::shared_mutex> lock(mMutex);
    const auto it = mAliases.find(type);
    return (it != mAliases.end()) ? it->second : type;
}

std::unique_ptr<EffectProcessor> EffectRegistry::Create(const std::string& type) const
{
    if (const auto entry = Find(type))
    {
        return entry->factory();
    }

    // Return passthrough for unknown types
    return std::make_unique<PassthroughProcessor>();
}

std::vector<EffectTypeInfo> EffectRegistry::GetAllTypes() const
{
    const auto entries = Entries();
    std::vector<EffectTypeInfo> result;
    result.reserve(entries.size());

    for (const auto& entry : entries)
    {
        result.push_back(entry->info);
    }

    return result;
}

std::vector<EffectTypeInfo> EffectRegistry::GetTypesByCategory(const std::string& category) const
{
    std::vector<EffectTypeInfo> result;

    for (const auto& entry : Entries())
    {
        if (entry->info.category == category)
        {
            result.push_back(entry->info);
        }
    }

    return result;
}

std::vector<std::string> EffectRegistry::GetCategories() const
{
    std::vector<std::string> categories;

    for (const auto& entry : Entries())
    {
        if (std::find(categories.begin(), categories.end(), entry->info.category) == categories.end())
        {
            categories.push_back(entry->info.category);
        }
    }

    return categories;
}

bool EffectRegistry::HasType(const std::string& type) const
{
    return Find(type) != nullptr;
}

std::optional<EffectTypeInfo> EffectRegistry::GetTypeInfo(const std::string& type) const
{
    if (const auto entry = Find(type))
    {
        return entry->info;
    }

    return std::nullopt;
}

std::shared_ptr<const ParameterDef> EffectRegistry::FindParameter(const std::string& type,
                                                                  const std::string& paramId) const
{
    if (const auto entry = Find(type))
    {
        for (const auto& param : entry->info.parameters)
        {
            if (param.id == paramId)
            {
                return {entry, &param};
            }
        }
    }

    return nullptr;
}
} // namespace guitarfx
