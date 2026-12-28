#pragma once

#include <filesystem>
#include <string>
#include <string_view>

namespace guitarfx::util
{
[[nodiscard]] inline std::filesystem::path PathFromUtf8(const std::string& value)
{
    return std::filesystem::path(std::u8string_view(reinterpret_cast<const char8_t*>(value.data()), value.size()));
}

[[nodiscard]] inline std::string PathToUtf8(const std::filesystem::path& path)
{
    const auto value = path.generic_u8string();
    return std::string(value.begin(), value.end());
}
} // namespace guitarfx::util