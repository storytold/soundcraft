//! Compiles the music engraver, which is C++, into the app. The web build has none of it.

use std::path::{Path, PathBuf};

const VEROVIO: &str = "cpp/verovio";

fn sources(folder: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(Path::new(VEROVIO).join(folder)) else { return Vec::new() };
    let mut files: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "cpp")).collect();
    files.sort();
    files
}

fn base(windows: bool, msvc: bool) -> cc::Build {
    let mut b = cc::Build::new();
    for folder in [
        "include",
        "include/vrv",
        "libmei/dist",
        "libmei/addons",
        "external/crc",
        "external/json",
        "external/midifile/include",
        "external/miniz-cpp",
        "external/pugixml/src",
        "external/tuning-library/include",
        "external/harfbuzz/src",
        "external/woff2/include",
        "external/woff2/src",
        "external/brotli/c/include",
    ] {
        b.include(Path::new(VEROVIO).join(folder));
    }
    if windows {
        b.include(Path::new(VEROVIO).join("include/win32")).define("NOMINMAX", None);
    }
    for off in ["DARMS", "PAE", "ABC", "GABC", "MXL", "HUMDRUM"] {
        b.define(&format!("NO_{off}_SUPPORT"), None);
    }
    b.define("NO_RUNTIME", None).define("NDEBUG", None).define("BROTLI_STATIC", None).define("PUGIXML_CHARCONV_FLOAT", None);
    b.define("RESOURCE_DIR", "\"\"");
    if msvc {
        b.flag("/utf-8").flag("/bigobj").define("_USE_MATH_DEFINES", None);
    } else if windows {
        b.flag("-Wa,-mbig-obj");
    }
    // Too slow to be edited in without it, even in a debug build; and its debug information takes gigabytes.
    b.opt_level(2).debug(false).warnings(false);
    b
}

fn main() {
    println!("cargo:rerun-if-changed=cpp");
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    if env("CARGO_CFG_TARGET_ARCH") == "wasm32" {
        return;
    }
    let windows = env("CARGO_CFG_TARGET_OS") == "windows";
    let msvc = env("CARGO_CFG_TARGET_ENV") == "msvc";
    let cpp = || {
        let mut b = base(windows, msvc);
        b.cpp(true).std("c++20");
        if msvc {
            b.flag("/EHsc");
        }
        b
    };
    let mut b = cpp();
    b.file("cpp/engrave.cpp");
    for folder in ["src", "libmei/dist", "libmei/addons", "external/crc", "external/midifile/src"] {
        b.files(sources(folder));
    }
    b.file(format!("{VEROVIO}/external/pugixml/src/pugixml.cpp"));
    b.compile("orion_engrave");
    let mut b = cpp();
    // The last is for a file its authors left out, which only Windows would look for.
    for lean in ["HB_LEAN", "HB_MINI", "HB_OPTIMIZE_SIZE_MORE", "HB_NO_WIN1256"] {
        b.define(lean, None);
    }
    b.define("HB_CONFIG_OVERRIDE_H", "\"verovio-hb-config.h\"");
    b.file(format!("{VEROVIO}/external/harfbuzz/src/verovio-harfbuzz.cc")).compile("orion_engrave_shaping");
    cpp().file(format!("{VEROVIO}/external/woff2/src/verovio-woff2.cc")).compile("orion_engrave_fonts");
    base(windows, msvc).file(format!("{VEROVIO}/external/brotli/c/verovio-brotli.c")).compile("orion_engrave_unpack");
}
