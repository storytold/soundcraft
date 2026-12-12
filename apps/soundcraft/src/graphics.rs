//! Graphics instance configuration, applied before wgpu can initialize any driver: Windows
//! backends and the DirectX 12 shader compiler, and the Intel Mac indirect-validation skip.

#[cfg(any(target_os = "macos", test))]
use eframe::wgpu::InstanceFlags;
#[cfg(any(target_os = "windows", test))]
use eframe::wgpu::{Backends, Dx12Compiler};
use eframe::{NativeOptions, egui_wgpu::WgpuSetup};

/// wgpu compiles its indirect-call validation compute shaders when it creates the device. On
/// Intel Macs (Monterey with integrated Intel graphics, issue #1679) Metal's compiler fails on
/// them ("Compiler encountered an internal error"), the device is lost and eframe exits before
/// the window opens. SoundCraft issues no indirect draws or dispatches, so Intel Macs skip them;
/// every other GPU keeps wgpu's default. Other Craft apps skip them on Intel Macs the same way.
#[cfg(any(target_os = "macos", test))]
pub fn skips_indirect_validation(macos: bool, intel: bool) -> bool {
    macos && intel
}

/// Leaves wgpu's indirect-call validation out of the instance eframe creates when `skip`.
/// `WGPU_VALIDATION_INDIRECT_CALL=1` still turns it back on.
#[cfg(any(target_os = "macos", test))]
pub fn configure_indirect_validation(options: &mut NativeOptions, skip: bool) {
    if !skip {
        return;
    }
    if let WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup {
        create.instance_descriptor.flags = create.instance_descriptor.flags.difference(InstanceFlags::VALIDATION_INDIRECT_CALL).with_env();
        log::info!(
            "Intel Mac graphics: indirect-call validation on: {}",
            create.instance_descriptor.flags.contains(InstanceFlags::VALIDATION_INDIRECT_CALL)
        );
    }
}

/// Default to DirectX 12 with FXC before creating the wgpu instance. Explicit
/// `WGPU_BACKEND` and `WGPU_DX12_COMPILER` choices, read by the caller, take precedence.
#[cfg(any(target_os = "windows", test))]
pub fn configure(options: &mut NativeOptions, backend_override: Option<Backends>, compiler_override: Option<Dx12Compiler>) {
    if let WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup {
        // eframe's default includes GL. Creating that backend can crash inside AMD's
        // atio6axx.dll before adapter selection or any Rust error handling runs, so the
        // window never appears. Choosing an adapter afterwards is too late: only leaving GL
        // out of the instance avoids it. This matches the verified WGPU_BACKEND=dx12
        // workaround without mutating process environment variables.
        create.instance_descriptor.backends = backend_override.unwrap_or(Backends::DX12);
        // Auto loads whichever dxcompiler.dll the DLL search path finds; SoundCraft ships
        // none, and without a matching dxil.dll the unsigned-DXIL warning fails wgpu's
        // indirect-validation pipeline and loses the device before the first frame
        // (issue #185). FXC uses the compiler that is part of Windows.
        create.instance_descriptor.backend_options.dx12.shader_compiler = compiler_override.unwrap_or(Dx12Compiler::Fxc);
        log::info!(
            "Windows graphics: backends={:?}, DX12 compiler={:?}",
            create.instance_descriptor.backends,
            create.instance_descriptor.backend_options.dx12.shader_compiler
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured_backends(backend_override: Option<Backends>) -> Backends {
        let mut options = NativeOptions::default();
        configure(&mut options, backend_override, None);
        let WgpuSetup::CreateNew(create) = options.wgpu_options.wgpu_setup else {
            panic!("default native options must create a wgpu instance");
        };
        create.instance_descriptor.backends
    }

    #[test]
    fn windows_default_initializes_only_dx12() {
        // eframe's own default (PRIMARY | GL) would initialize OpenGL as well.
        let WgpuSetup::CreateNew(eframe_default) = NativeOptions::default().wgpu_options.wgpu_setup else {
            panic!("default native options must create a wgpu instance");
        };
        assert!(eframe_default.instance_descriptor.backends.contains(Backends::GL));
        assert_eq!(configured_backends(None), Backends::DX12);
    }

    #[test]
    fn windows_default_uses_fxc_instead_of_searching_for_dxc() {
        let mut options = NativeOptions::default();
        if let WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup {
            // Auto can find an unrelated DXC without its matching DXIL runtime (issue #185).
            create.instance_descriptor.backend_options.dx12.shader_compiler = Dx12Compiler::Auto;
        }
        configure(&mut options, None, None);
        let WgpuSetup::CreateNew(create) = options.wgpu_options.wgpu_setup else {
            panic!("default native options must create a wgpu instance");
        };
        assert!(matches!(create.instance_descriptor.backend_options.dx12.shader_compiler, Dx12Compiler::Fxc));
    }

    #[test]
    fn explicit_compiler_override_is_preserved() {
        for compiler in [Dx12Compiler::Fxc, Dx12Compiler::Auto, Dx12Compiler::DynamicDxc { dxc_path: "custom/dxcompiler.dll".into() }] {
            let mut options = NativeOptions::default();
            configure(&mut options, None, Some(compiler.clone()));
            let WgpuSetup::CreateNew(create) = options.wgpu_options.wgpu_setup else {
                panic!("default native options must create a wgpu instance");
            };
            match (compiler, create.instance_descriptor.backend_options.dx12.shader_compiler) {
                (Dx12Compiler::Fxc, Dx12Compiler::Fxc) | (Dx12Compiler::Auto, Dx12Compiler::Auto) => {}
                (Dx12Compiler::DynamicDxc { dxc_path: expected }, Dx12Compiler::DynamicDxc { dxc_path: actual }) => {
                    assert_eq!(actual, expected);
                }
                (expected, actual) => panic!("compiler override changed from {expected:?} to {actual:?}"),
            }
        }
    }

    fn instance_flags(options: &NativeOptions) -> InstanceFlags {
        let WgpuSetup::CreateNew(create) = &options.wgpu_options.wgpu_setup else {
            panic!("default native options must create a wgpu instance");
        };
        create.instance_descriptor.flags
    }

    #[test]
    fn intel_macs_skip_the_indirect_validation_shaders() {
        // Metal's Intel compiler failed on them, losing the device before the window opened (#1679).
        assert!(skips_indirect_validation(true, true));
        // Apple silicon, Windows and Linux keep wgpu's validation.
        for (macos, intel) in [(true, false), (false, true), (false, false)] {
            assert!(!skips_indirect_validation(macos, intel), "macos={macos} intel={intel}");
        }
        let mut options = NativeOptions::default();
        if let WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup {
            create.instance_descriptor.flags |= InstanceFlags::VALIDATION_INDIRECT_CALL;
        }
        let before = instance_flags(&options);
        configure_indirect_validation(&mut options, false);
        assert_eq!(instance_flags(&options), before, "flags untouched when not skipping");
        // An explicit WGPU_VALIDATION_INDIRECT_CALL in the test's environment decides it instead.
        if std::env::var_os("WGPU_VALIDATION_INDIRECT_CALL").is_none() {
            configure_indirect_validation(&mut options, true);
            let after = instance_flags(&options);
            assert!(!after.contains(InstanceFlags::VALIDATION_INDIRECT_CALL));
            assert!(after.contains(before.difference(InstanceFlags::VALIDATION_INDIRECT_CALL)), "other flags kept: {before:?} -> {after:?}");
        }
    }

    /// `WGPU_VALIDATION_INDIRECT_CALL=1` turns the validation back on even when it is skipped.
    /// Tests can't set environment variables (`set_var` is unsafe, and unsafe code is forbidden
    /// here), so this runs itself again as a child process with the variable set.
    #[test]
    fn the_environment_turns_indirect_validation_back_on() {
        const NAME: &str = "graphics::tests::the_environment_turns_indirect_validation_back_on";
        const CHILD: &str = "SOUNDCRAFT_INDIRECT_VALIDATION_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let mut options = NativeOptions::default();
            if let WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup {
                // Start without it, so only the environment can put it back.
                create.instance_descriptor.flags.remove(InstanceFlags::VALIDATION_INDIRECT_CALL);
            }
            configure_indirect_validation(&mut options, true);
            assert!(instance_flags(&options).contains(InstanceFlags::VALIDATION_INDIRECT_CALL));
            return;
        }
        let exe = std::env::current_exe().expect("test binary path");
        let out = std::process::Command::new(exe)
            .args(["--exact", NAME, "--test-threads=1"])
            .env(CHILD, "1")
            .env("WGPU_VALIDATION_INDIRECT_CALL", "1")
            .output()
            .expect("run the test binary again");
        let stdout = String::from_utf8_lossy(&out.stdout);
        // `--exact` matching nothing would pass too, so the child must report this one test.
        assert!(out.status.success() && stdout.contains("1 passed"), "child test failed:\n{stdout}{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn explicit_backend_override_is_preserved() {
        for backends in [Backends::VULKAN, Backends::GL, Backends::DX12, Backends::VULKAN | Backends::DX12, Backends::empty()] {
            assert_eq!(configured_backends(Some(backends)), backends);
        }
    }
}
