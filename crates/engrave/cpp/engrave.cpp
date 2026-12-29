// Verovio behind a C interface, with its fonts in the app. Licence: LGPL-3.0, as Verovio.

#include "iopae.h"
#include "toolkit.h"
#include "vrv.h"

#include <algorithm>
#include <cstdint>
#include <cstring>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

namespace
{
std::mutex lock;
std::map<std::string, std::vector<unsigned char>> &files()
{
    static std::map<std::string, std::vector<unsigned char>> all;
    return all;
}
} // namespace

namespace vrv
{
std::vector<unsigned char> OrionResource(const std::string &filename)
{
    const std::size_t slash = filename.find_last_of('/');
    const std::lock_guard<std::mutex> held(lock);
    const auto it = files().find(slash == std::string::npos ? filename : filename.substr(slash + 1));
    return it == files().end() ? std::vector<unsigned char>() : it->second;
}

// Its reader and writer of Plaine & Easie are left out (they don't compile with every compiler), but other parts name
// them: not every linker drops those parts first, so each name is here, and does nothing.
PAEInput::PAEInput(Doc *doc) : Input(doc) {}
PAEInput::~PAEInput() {}
nlohmann::json PAEInput::GetValidationLog()
{
    return {};
}
PAEOutput::PAEOutput(Doc *doc) : Output(doc) {}
PAEOutput::~PAEOutput() {}
std::string PAEOutput::Export()
{
    return {};
}
bool PAEOutput::WriteObject(Object *)
{
    return false;
}
bool PAEOutput::WriteObjectEnd(Object *)
{
    return false;
}
std::string PAEOutput::GetPaeDur(data_DURATION, int)
{
    return {};
}
} // namespace vrv

struct OrionEngraver
{
    vrv::Toolkit toolkit;
    std::string page;
};

extern "C"
{
// Not while an engraver is made.
void orion_engrave_file(const char *name, const unsigned char *data, std::int32_t length)
{
    try {
        const std::lock_guard<std::mutex> held(lock);
        files()[name].assign(data, data + length);
    }
    catch (...) {
    }
}

OrionEngraver *orion_engrave_new()
{
    try {
        vrv::EnableLog(vrv::LOG_OFF);
        return new OrionEngraver();
    }
    catch (...) {
        return nullptr;
    }
}

void orion_engrave_free(OrionEngraver *e)
{
    try {
        delete e;
    }
    catch (...) {
    }
}

// How many pages the score has with these options (JSON); -1 when it can't be read.
std::int32_t orion_engrave_load(OrionEngraver *e, const char *options, const char *music)
{
    try {
        if (!e->toolkit.SetOptions(options) || !e->toolkit.LoadData(music)) return -1;
        return e->toolkit.GetPageCount();
    }
    catch (...) {
        return -1;
    }
}

// Engraves page `n`, from 1; the length of its SVG, which orion_engrave_take copies.
std::int32_t orion_engrave_page(OrionEngraver *e, std::int32_t n)
{
    try {
        e->page = e->toolkit.RenderToSVG(n);
        return static_cast<std::int32_t>(e->page.size());
    }
    catch (...) {
        e->page.clear();
        return 0;
    }
}

void orion_engrave_take(const OrionEngraver *e, char *into, std::int32_t room)
{
    if (room > 0) std::memcpy(into, e->page.data(), std::min(static_cast<std::size_t>(room), e->page.size()));
}
} // extern "C"
