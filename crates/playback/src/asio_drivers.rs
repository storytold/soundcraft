//! The ASIO drivers installed on this computer, read from where each registers itself. No driver is loaded for it: only
//! one can be at a time, and some take a while.

/// Whether this build can open ASIO drivers (the `asio` feature).
pub const BUILT: bool = cfg!(all(windows, feature = "asio"));

/// The drivers' names, as ASIO lists them. Those that only pass the sound on to Windows' own driver are left out: they
/// belong to no audio interface.
pub fn installed() -> Vec<String> {
    let mut names = registered();
    names.retain(|n| !passes_on(n));
    names.sort();
    names.dedup();
    names
}

#[cfg(windows)]
fn registered() -> Vec<String> {
    let Ok(all) = windows_registry::LOCAL_MACHINE.open("SOFTWARE\\ASIO") else { return Vec::new() };
    let Ok(keys) = all.keys() else { return Vec::new() };
    // A driver goes by its description, and by its key when it has none.
    let name = |key: String| all.open(&key).and_then(|k| k.get_string("Description")).ok().filter(|d| !d.trim().is_empty()).unwrap_or(key);
    keys.map(name).collect()
}

#[cfg(not(windows))]
fn registered() -> Vec<String> {
    Vec::new()
}

fn passes_on(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["asio4all", "generic low latency", "fl studio asio", "flexasio", "asio2wasapi", "realtek asio", "voicemeeter"].iter().any(|g| name.contains(g))
}

#[cfg(test)]
mod tests {
    #[test]
    fn drivers_that_belong_to_no_interface_are_left_out() {
        for (name, out) in
            [("ASIO4ALL v2", true), ("Generic Low Latency ASIO Driver", true), ("Mackie Onyx Blackbird ASIO", false), ("ASIO Fireface USB", false)]
        {
            assert_eq!(super::passes_on(name), out, "{name}");
        }
        #[cfg(not(windows))]
        assert!(super::installed().is_empty());
    }
}
