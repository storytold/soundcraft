//! What Windows' reason for not loading a plugin means, and what to try.

/// `why`, the system's reason a plugin's binary didn't load, after a plain sentence about it when
/// it is a Windows error with a common cause. The system's words stay, for a bug report.
pub(crate) fn explained(why: String) -> String {
    // (elsewhere the same numbers mean other things)
    match error_code(&why).filter(|_| cfg!(windows)).and_then(advice) {
        Some(advice) => format!("{advice} Windows says: {why}"),
        None => why,
    }
}

/// What to say when the bundle at `path` holds no binary this computer can load.
pub(crate) fn no_binary(path: &std::path::Path) -> String {
    let only_32_bit = cfg!(all(windows, not(target_arch = "x86"))) && only_32_bit(path);
    let kind = if cfg!(target_arch = "aarch64") { "ARM64" } else { "64-bit" };
    if only_32_bit {
        format!("no loadable binary: it has only a 32-bit Windows version. Install its {kind} version.")
    } else {
        "no loadable binary".into()
    }
}

/// Whether the bundle at `path` holds a 32-bit Windows binary and no folder for any other Windows.
fn only_32_bit(path: &std::path::Path) -> bool {
    let contents = path.join("Contents");
    let others = ["x86_64-win", "arm64-win", "arm64ec-win", "arm64x-win"];
    let binaries = std::fs::read_dir(contents.join("x86-win")).into_iter().flatten().flatten();
    binaries.map(|file| file.path()).any(|file| crate::scan::is_vst3_path(&file) && file.is_file())
        && !others.iter().any(|dir| contents.join(dir).exists())
}

/// The number in the "(os error 126)" that ends the text of a system error.
fn error_code(why: &str) -> Option<u32> {
    why.trim_end().strip_suffix(')')?.rsplit_once("(os error ")?.1.parse().ok()
}

/// What is wrong, and what to try, for the Windows error `code`.
fn advice(code: u32) -> Option<&'static str> {
    Some(match code {
        // ERROR_ACCESS_DENIED
        5 => "Windows doesn't allow opening it. Check the file's permissions and your security software.",
        // ERROR_NOT_ENOUGH_MEMORY, ERROR_COMMITMENT_LIMIT
        8 | 1455 => "the computer ran out of memory. Close other programs, then retry it.",
        // ERROR_SHARING_VIOLATION
        32 => "another program is using it, maybe its installer. Retry it when that is done.",
        // ERROR_MOD_NOT_FOUND, ERROR_DLL_NOT_FOUND
        126 | 1157 => {
            "another file it needs wasn't found. Reinstalling the plugin or installing the Microsoft Visual C++ Redistributable usually helps. Then retry it."
        }
        // ERROR_PROC_NOT_FOUND
        127 => "another file it needs is the wrong version, or it needs a newer Windows. Update or reinstall the plugin, then retry it.",
        // ERROR_BAD_EXE_FORMAT, ERROR_EXE_MACHINE_TYPE_MISMATCH
        193 | 216 if cfg!(target_arch = "aarch64") => {
            "it, or a file it needs, isn't for ARM64 Windows or is damaged. Install its ARM64 version, then retry it."
        }
        193 | 216 if cfg!(target_arch = "x86") => {
            "it, or a file it needs, isn't for a 32-bit program or is damaged. Install its 32-bit version, then retry it."
        }
        193 | 216 => "it, or a file it needs, isn't for 64-bit Windows or is damaged. Install its 64-bit version, then retry it.",
        // ERROR_VIRUS_INFECTED, ERROR_VIRUS_DELETED
        225 | 226 => "your security software blocked it. Check what it says about this file.",
        // ERROR_INVALID_IMAGE_HASH
        577 => "Windows couldn't verify its signature. Reinstall it from its maker's website.",
        // ERROR_DLL_INIT_FAILED
        1114 => "it, or a file it needs, failed while starting up. Updating or reinstalling the plugin may help.",
        // ERROR_ACCESS_DISABLED_BY_POLICY, ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION
        1260 | 4551 => "a Windows security policy blocked it, such as Smart App Control. Look for a newer, signed version.",
        // ERROR_SXS_CANT_GEN_ACTCTX
        14001 => {
            "a Windows component it needs is missing, often an older Microsoft Visual C++ Redistributable (2005 or 2008). Install that, then retry it."
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_read_from_the_end_of_the_systems_text() {
        assert_eq!(error_code("LoadLibraryExW failed: The specified module could not be found. (os error 126)"), Some(126));
        assert_eq!(error_code("LoadLibraryExW failed: Le module est introuvable. (os error 126)\n"), Some(126), "in any language");
        for other in ["", "dlopen failed: x.so: invalid ELF header", "(os error 126) and more", "(os error )", "(os error -1)"] {
            assert_eq!(error_code(other), None, "{other}");
        }
    }

    #[test]
    fn a_reason_without_advice_is_left_as_it_is() {
        for why in ["dlopen failed: no such file", "LoadLibraryExW failed: Something rare. (os error 9999)"] {
            assert_eq!(explained(why.into()), why);
        }
    }

    #[test]
    fn a_bundle_with_only_a_32_bit_binary_says_so() {
        let dir = std::env::temp_dir().join(format!("sc-vst3-32-bit-{}.vst3", std::process::id()));
        assert_eq!(no_binary(&dir), "no loadable binary");
        let old = dir.join("Contents").join("x86-win");
        std::fs::create_dir_all(&old).unwrap();
        assert_eq!(no_binary(&dir), "no loadable binary", "an empty folder is no version");
        std::fs::write(old.join("P.vst3"), b"MZ").unwrap();
        assert_eq!(no_binary(&dir).contains("32-bit"), cfg!(all(windows, not(target_arch = "x86"))));
        // (as an ARM64 computer meets it)
        std::fs::create_dir_all(dir.join("Contents").join("x86_64-win")).unwrap();
        assert_eq!(no_binary(&dir), "no loadable binary", "there is another version");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_errors_get_advice_and_keep_the_systems_words() {
        use windows_sys::Win32::Foundation as w;
        let says = [
            (w::ERROR_ACCESS_DENIED, "permissions"),
            (w::ERROR_NOT_ENOUGH_MEMORY, "memory"),
            (w::ERROR_COMMITMENT_LIMIT, "memory"),
            (w::ERROR_SHARING_VIOLATION, "another program"),
            (w::ERROR_MOD_NOT_FOUND, "wasn't found"),
            (w::ERROR_DLL_NOT_FOUND, "wasn't found"),
            (w::ERROR_PROC_NOT_FOUND, "wrong version"),
            (w::ERROR_BAD_EXE_FORMAT, "damaged"),
            (w::ERROR_EXE_MACHINE_TYPE_MISMATCH, "damaged"),
            (w::ERROR_VIRUS_INFECTED, "security software"),
            (w::ERROR_VIRUS_DELETED, "security software"),
            (w::ERROR_INVALID_IMAGE_HASH, "signature"),
            (w::ERROR_DLL_INIT_FAILED, "starting up"),
            (w::ERROR_ACCESS_DISABLED_BY_POLICY, "policy"),
            (w::ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION, "policy"),
            (w::ERROR_SXS_CANT_GEN_ACTCTX, "Visual C++"),
        ];
        for (code, cause) in says {
            let system = format!("LoadLibraryExW failed: {}", std::io::Error::from_raw_os_error(code.cast_signed()));
            let text = explained(system.clone());
            assert!(text.contains(cause) && text.ends_with(&system), "{code}: {text}");
        }
    }
}
