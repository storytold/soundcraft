//! Compiles the guitar rig's engine, which is C++, into the app. The web build has none of it.

use std::path::{Path, PathBuf};

fn sources(folder: &Path, into: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for path in entries.flatten().map(|e| e.path()) {
        if path.is_dir() {
            sources(&path, into);
        } else if path.extension().is_some_and(|e| e == "cpp") {
            into.push(path);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=cpp");
    println!("cargo:rerun-if-env-changed=ORION_GUITAR_AVX2");
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    if env("CARGO_CFG_TARGET_ARCH") == "wasm32" {
        return;
    }
    let mut files = vec![PathBuf::from("cpp/guitar.cpp")];
    for folder in ["cpp/core", "cpp/third/nam", "cpp/third/audiodsptools"] {
        sources(Path::new(folder), &mut files);
    }
    files.sort();
    let mut b = cc::Build::new();
    b.cpp(true).std("c++20").files(&files).define("NOMINMAX", None).define("NAM_ENABLE_A2_FAST", "1").define("NDEBUG", None);
    for folder in [
        "core",
        "third/nam",
        "third/nam/NAM",
        "third/eigen",
        "third/audiodsptools",
        "third/json",
        "third/signalsmith",
        "third/signalsmith/include",
        "third/stftpitchshift",
    ] {
        b.include(format!("cpp/{folder}"));
    }
    // Too slow to be played without it, even in a debug build.
    b.opt_level(3).warnings(false);
    let msvc = env("CARGO_CFG_TARGET_ENV") == "msvc";
    if msvc {
        b.flag("/utf-8").flag("/EHsc").flag("/bigobj").define("_USE_MATH_DEFINES", None);
    }
    if env("CARGO_CFG_TARGET_OS") == "windows" && !msvc {
        b.flag("-Wa,-mbig-obj");
    }
    // Models of amplifiers run two to three times as fast with it. An app built on a computer that has it needs one that has
    // it: ORION_GUITAR_AVX2=0 builds one for any.
    if wants_avx2(&env) {
        if msvc {
            b.flag("/arch:AVX2");
        } else {
            b.flag("-mavx2").flag("-mfma");
        }
    } else if env("CARGO_CFG_TARGET_ARCH") == "x86_64" && !msvc {
        // Its Fourier transform takes what every 64-bit processor since 2005 has.
        b.flag("-msse3");
    }
    b.compile("orion_guitar");
}

fn wants_avx2(env: &dyn Fn(&str) -> String) -> bool {
    if env("CARGO_CFG_TARGET_ARCH") != "x86_64" {
        return false;
    }
    match env("ORION_GUITAR_AVX2").as_str() {
        "0" => false,
        "" => env("HOST") == env("TARGET") && this_computer_has_avx2(),
        _ => true,
    }
}

#[cfg(target_arch = "x86_64")]
fn this_computer_has_avx2() -> bool {
    std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma")
}

#[cfg(not(target_arch = "x86_64"))]
fn this_computer_has_avx2() -> bool {
    false
}
