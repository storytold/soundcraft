//! Compiles Valvra's models, which are C++, into the app. The web build has none of them.

fn main() {
    println!("cargo:rerun-if-changed=cpp");
    if std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "wasm32") {
        return;
    }
    let mut b = cc::Build::new();
    b.cpp(true).std("c++20").include("cpp/dsp").file("cpp/valvra.cpp");
    for name in ["CathodeBounce", "ComponentVariation", "JilesAtherton", "KorenPentode", "KorenTriode", "PowerSupplySag"] {
        b.file(format!("cpp/dsp/{name}.cpp"));
    }
    // These models are too slow to be played without it, even in a debug build.
    b.opt_level(3).define("NDEBUG", None).warnings(false);
    // Their headers have comments in UTF-8.
    b.flag_if_supported("/utf-8").flag_if_supported("/EHsc").flag_if_supported("/bigobj").flag_if_supported("-fno-math-errno");
    b.compile("orion_valvra");
}
