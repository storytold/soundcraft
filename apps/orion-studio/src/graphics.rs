//! Windows graphics: which wgpu backend draws the window, decided before the window's graphics start.

use eframe::{
    NativeOptions,
    egui_wgpu::WgpuSetup,
    wgpu::{Backend, Backends, DeviceType, Dx12Compiler},
};

/// One adapter seen by the start-up check.
#[derive(Clone, Debug)]
pub struct ListedAdapter {
    pub backend: Backend,
    pub device_type: DeviceType,
    pub name: String,
}

/// What draws the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Renderer {
    /// `WGPU_BACKEND` was set: its backends are used as they are, and nothing was checked.
    Override(Backends),
    /// A DirectX 12 adapter that isn't a software renderer exists, or the check could not tell:
    /// DirectX 12 only, as before.
    Dx12,
    /// Every DirectX 12 adapter draws on the CPU (Windows' software renderer), or there is none:
    /// wgpu's OpenGL backend, which runs on the GPU's own driver.
    Gl,
}

impl Renderer {
    pub fn backends(&self) -> Backends {
        match self {
            Self::Override(backends) => *backends,
            Self::Dx12 => Backends::DX12,
            Self::Gl => Backends::GL,
        }
    }
}

/// Picks the renderer and says why, for the log. `list_dx12` lists the DirectX 12 adapters
/// (keeping no device), or returns `None` when it cannot; it isn't called at all when
/// `WGPU_BACKEND` is set.
pub fn choose(backend_override: Option<Backends>, list_dx12: impl FnOnce() -> Option<Vec<ListedAdapter>>) -> (Renderer, String) {
    if let Some(backends) = backend_override {
        return (Renderer::Override(backends), "WGPU_BACKEND is set, so no adapter check".to_owned());
    }
    let Some(adapters) = list_dx12() else {
        return (Renderer::Dx12, "the DirectX 12 adapters could not be listed".to_owned());
    };
    if let Some(hardware) = adapters.iter().find(|a| a.backend == Backend::Dx12 && a.device_type != DeviceType::Cpu) {
        return (Renderer::Dx12, format!("DirectX 12 adapter {:?} ({:?})", hardware.name, hardware.device_type));
    }
    let names: Vec<&str> = adapters.iter().map(|a| a.name.as_str()).collect();
    (Renderer::Gl, format!("no DirectX 12 adapter other than software renderers {names:?}"))
}

/// Asks a throwaway wgpu instance which DirectX 12 adapters exist. It makes no surface and keeps no
/// device; wgpu's DirectX 12 backend may open one of its own while listing, to read features.
#[cfg(target_os = "windows")]
pub fn list_dx12_adapters(options: &NativeOptions) -> Option<Vec<ListedAdapter>> {
    use std::{
        pin::pin,
        task::{Context, Poll, Waker},
    };
    let WgpuSetup::CreateNew(create) = &options.wgpu_options.wgpu_setup else {
        return None;
    };
    let instance = eframe::wgpu::Instance::new(eframe::wgpu::InstanceDescriptor {
        backends: Backends::DX12,
        flags: create.instance_descriptor.flags,
        memory_budget_thresholds: create.instance_descriptor.memory_budget_thresholds,
        backend_options: create.instance_descriptor.backend_options.clone(),
        display: None,
    });
    // Natively wgpu has the list ready at once; anything else counts as "could not list".
    let Poll::Ready(adapters) = pin!(instance.enumerate_adapters(Backends::DX12)).poll(&mut Context::from_waker(Waker::noop())) else {
        return None;
    };
    Some(
        adapters
            .iter()
            .map(|adapter| {
                let info = adapter.get_info();
                ListedAdapter { backend: info.backend, device_type: info.device_type, name: info.name }
            })
            .collect(),
    )
}

/// Sets the backends `renderer` names, and the DirectX 12 shader compiler (FXC unless
/// `WGPU_DX12_COMPILER` chose one), before eframe creates the wgpu instance.
pub fn configure(options: &mut NativeOptions, renderer: &Renderer, compiler_override: Option<Dx12Compiler>) {
    if let WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup {
        // eframe's default includes GL. Creating that backend can crash inside AMD's
        // atio6axx.dll before adapter selection or any Rust error handling runs, so the
        // window never appears. Choosing an adapter afterwards is too late: only leaving GL
        // out of the instance avoids it. This matches the verified WGPU_BACKEND=dx12
        // workaround without mutating process environment variables. GL is used only when
        // no hardware DirectX 12 adapter exists (`choose`), so a GPU with one never loads it.
        create.instance_descriptor.backends = renderer.backends();
        // Auto loads whichever dxcompiler.dll the DLL search path finds; Orion-Studio ships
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

/// Chooses the renderer from `WGPU_BACKEND` and the adapter check, sets it (and the shader
/// compiler) in `options`, and logs which one and why.
#[cfg(target_os = "windows")]
pub fn prepare(options: &mut NativeOptions) -> Renderer {
    let compiler_override = Dx12Compiler::from_env();
    // The check's instance gets the same compiler setting as the window's.
    if let WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup {
        create.instance_descriptor.backend_options.dx12.shader_compiler = compiler_override.clone().unwrap_or(Dx12Compiler::Fxc);
    }
    let mut took = None;
    let (renderer, reason) = choose(Backends::from_env(), || {
        let started = std::time::Instant::now();
        let adapters = list_dx12_adapters(options);
        took = Some(started.elapsed());
        adapters
    });
    let checked = took.map_or_else(|| "not run".to_owned(), |took| format!("{} ms", took.as_millis()));
    log::info!("Windows graphics: renderer {renderer:?}, because {reason} (adapter check: {checked})");
    configure(options, &renderer, compiler_override);
    renderer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured_backends(renderer: &Renderer) -> Backends {
        let mut options = NativeOptions::default();
        configure(&mut options, renderer, None);
        let WgpuSetup::CreateNew(create) = options.wgpu_options.wgpu_setup else {
            panic!("default native options must create a wgpu instance");
        };
        create.instance_descriptor.backends
    }

    fn adapter(backend: Backend, device_type: DeviceType) -> ListedAdapter {
        ListedAdapter { backend, device_type, name: format!("{backend:?} {device_type:?}") }
    }

    fn chosen(adapters: Vec<ListedAdapter>) -> Renderer {
        choose(None, || Some(adapters)).0
    }

    #[test]
    fn windows_default_initializes_only_dx12() {
        // eframe's own default (PRIMARY | GL) would initialize OpenGL as well.
        let WgpuSetup::CreateNew(eframe_default) = NativeOptions::default().wgpu_options.wgpu_setup else {
            panic!("default native options must create a wgpu instance");
        };
        assert!(eframe_default.instance_descriptor.backends.contains(Backends::GL));
        assert_eq!(configured_backends(&Renderer::Dx12), Backends::DX12);
    }

    #[test]
    fn a_hardware_dx12_adapter_keeps_dx12_without_gl() {
        for device_type in [DeviceType::DiscreteGpu, DeviceType::IntegratedGpu, DeviceType::VirtualGpu, DeviceType::Other] {
            // Windows lists its software renderer next to the GPU; the GPU decides.
            let renderer = chosen(vec![adapter(Backend::Dx12, DeviceType::Cpu), adapter(Backend::Dx12, device_type)]);
            assert_eq!(renderer, Renderer::Dx12, "{device_type:?}");
            assert!(!configured_backends(&renderer).contains(Backends::GL), "{device_type:?}: GL must stay out of the instance");
        }
    }

    #[test]
    fn only_software_dx12_adapters_switch_to_gl() {
        for adapters in [vec![adapter(Backend::Dx12, DeviceType::Cpu)], vec![], vec![adapter(Backend::Dx12, DeviceType::Cpu); 2]] {
            let renderer = chosen(adapters.clone());
            assert_eq!(renderer, Renderer::Gl, "{adapters:?}");
            assert!(!configured_backends(&renderer).contains(Backends::DX12), "{adapters:?}: the software renderer must not win over GL");
        }
        // A GPU on another backend is no DirectX 12 adapter.
        assert_eq!(chosen(vec![adapter(Backend::Dx12, DeviceType::Cpu), adapter(Backend::Vulkan, DeviceType::DiscreteGpu)]), Renderer::Gl);
    }

    #[test]
    fn an_adapter_list_that_cannot_be_read_keeps_dx12() {
        assert_eq!(choose(None, || None).0, Renderer::Dx12);
    }

    #[test]
    fn windows_default_uses_fxc_instead_of_searching_for_dxc() {
        let mut options = NativeOptions::default();
        if let WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup {
            // Auto can find an unrelated DXC without its matching DXIL runtime (issue #185).
            create.instance_descriptor.backend_options.dx12.shader_compiler = Dx12Compiler::Auto;
        }
        configure(&mut options, &Renderer::Dx12, None);
        let WgpuSetup::CreateNew(create) = options.wgpu_options.wgpu_setup else {
            panic!("default native options must create a wgpu instance");
        };
        assert!(matches!(create.instance_descriptor.backend_options.dx12.shader_compiler, Dx12Compiler::Fxc));
    }

    #[test]
    fn explicit_compiler_override_is_preserved() {
        for compiler in [Dx12Compiler::Fxc, Dx12Compiler::Auto, Dx12Compiler::DynamicDxc { dxc_path: "custom/dxcompiler.dll".into() }] {
            let mut options = NativeOptions::default();
            configure(&mut options, &Renderer::Dx12, Some(compiler.clone()));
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

    #[test]
    fn explicit_backend_override_is_preserved() {
        for backends in [Backends::VULKAN, Backends::GL, Backends::DX12, Backends::VULKAN | Backends::DX12, Backends::empty()] {
            let (renderer, _) = choose(Some(backends), || panic!("the adapter check must not run when WGPU_BACKEND is set"));
            assert_eq!(configured_backends(&renderer), backends);
        }
    }
}
