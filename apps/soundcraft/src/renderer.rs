//! Which renderer the window starts with, and the macOS fallback from wgpu to eframe's OpenGL
//! (glow) renderer.
//!
//! Some older Macs can't give wgpu a device: on an Intel Mac on Monterey, Metal's compiler failed
//! on a compute pipeline wgpu builds when it creates the device, the device was lost and the app
//! quit before its window opened (#1679). On macOS SoundCraft then starts again with OpenGL, a
//! separate renderer (not wgpu's GL backend), keeping wgpu's validation as it is. The approach
//! follows PDFCraft (storytold/pdfcraft#530).
//!
//! The app is created at most once across both attempts: everything the window starts (audio,
//! the control server, agents) is inside the one-shot creator that [`Once`] hands to whichever
//! attempt gets as far as creating the app.

use std::cell::RefCell;
use std::fmt::Display;
use std::rc::Rc;

/// A renderer eframe can start the window with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Renderer {
    Wgpu,
    /// eframe's OpenGL renderer. Built on macOS only.
    Glow,
}

impl Renderer {
    /// The name the log uses, so a tester can report which one ran.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Renderer::Wgpu => "wgpu",
            Renderer::Glow => "OpenGL (glow)",
        }
    }
}

/// The renderer `SOUNDCRAFT_RENDERER` asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Choice {
    /// Unset: wgpu, and on macOS OpenGL if wgpu can't start.
    #[default]
    Auto,
    /// `wgpu`: wgpu only; a failure is reported, not worked around.
    Wgpu,
    /// `gl`, `opengl` or `glow` (macOS): OpenGL from the start, for a GPU where wgpu starts but misbehaves.
    Glow,
}

impl Choice {
    /// Parses the variable `name`'s `value`. Unset or blank is [`Choice::Auto`]; anything
    /// unrecognised is too, with a warning that names the variable.
    pub(crate) fn parse(name: &str, value: Option<&str>) -> Choice {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") => Choice::Auto,
            Some("wgpu") => Choice::Wgpu,
            Some("gl" | "opengl" | "glow") => Choice::Glow,
            Some(other) => {
                log::warn!("{name}={other:?} is not wgpu or gl; ignored");
                Choice::Auto
            }
        }
    }

    /// What this choice means on a platform with (`fallback`) or without the OpenGL renderer:
    /// without it, every choice starts wgpu and never falls back.
    pub(crate) fn on_platform(self, fallback: bool) -> Choice {
        if fallback { self } else { Choice::Auto }
    }

    fn first(self) -> Renderer {
        if self == Choice::Glow { Renderer::Glow } else { Renderer::Wgpu }
    }
}

/// A value that the first attempt to create the app takes; a later attempt finds it gone.
pub(crate) struct Once<T>(Rc<RefCell<Option<T>>>);

impl<T> Clone for Once<T> {
    fn clone(&self) -> Self {
        Once(Rc::clone(&self.0))
    }
}

impl<T> Once<T> {
    fn new(value: T) -> Self {
        Once(Rc::new(RefCell::new(Some(value))))
    }

    /// The value, the first time only.
    pub(crate) fn take(&self) -> Option<T> {
        self.0.borrow_mut().take()
    }

    /// Whether an attempt has created the app.
    pub(crate) fn taken(&self) -> bool {
        self.0.borrow().is_none()
    }
}

/// Starts the window with `choice`'s renderer by calling `run`, which gets that renderer and
/// `init` wrapped in a [`Once`]. Starts again with OpenGL only when the choice was
/// [`Choice::Auto`], `fallback` allows it (macOS), the first attempt failed with a GPU error
/// (`gpu_error`), and it failed before taking `init`, so before the app was created.
pub(crate) fn start<T, E: Display>(
    choice: Choice,
    fallback: bool,
    init: T,
    mut run: impl FnMut(Renderer, Once<T>) -> Result<(), E>,
    gpu_error: impl Fn(&E) -> bool,
) -> Result<(), E> {
    let choice = choice.on_platform(fallback);
    let once = Once::new(init);
    match run(choice.first(), once.clone()) {
        Err(e) if choice == Choice::Auto && fallback && !once.taken() && gpu_error(&e) => {
            log::error!("the wgpu renderer didn't start: {e}. Starting with OpenGL instead; SOUNDCRAFT_RENDERER=gl skips wgpu.");
            run(Renderer::Glow, once)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    enum Failure {
        Gpu,
        Other,
    }

    impl Display for Failure {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{self:?}")
        }
    }

    /// One start-up with stubbed renderers. `wgpu` is what a wgpu attempt does; it gets a
    /// function that creates the app (audio, control server…), as eframe's app creator would.
    /// OpenGL always starts and creates the app. Returns the result, the renderers tried, and how
    /// many times the app was created.
    fn start_with(choice: Choice, fallback: bool, wgpu: fn(&mut dyn FnMut()) -> Result<(), Failure>) -> (Result<(), Failure>, Vec<Renderer>, u32) {
        let mut created = 0;
        let mut tried = Vec::new();
        let result = start(
            choice,
            fallback,
            (),
            |renderer, once| {
                tried.push(renderer);
                let mut create = || {
                    if once.take().is_some() {
                        created += 1;
                    }
                };
                match renderer {
                    Renderer::Wgpu => wgpu(&mut create),
                    Renderer::Glow => {
                        create();
                        Ok(())
                    }
                }
            },
            |e| *e == Failure::Gpu,
        );
        (result, tried, created)
    }

    fn wgpu_fails_before_the_app(_: &mut dyn FnMut()) -> Result<(), Failure> {
        Err(Failure::Gpu)
    }

    #[test]
    fn a_wgpu_failure_before_the_app_starts_again_with_opengl_once() {
        let (result, tried, created) = start_with(Choice::Auto, true, wgpu_fails_before_the_app);
        assert_eq!(result, Ok(()));
        assert_eq!(tried, [Renderer::Wgpu, Renderer::Glow]);
        assert_eq!(created, 1, "the app, audio and control server start once");
    }

    #[test]
    fn no_second_start_once_the_app_was_created() {
        // The app was created, then the renderer failed: starting again would create it twice.
        let (result, tried, created) = start_with(Choice::Auto, true, |create| {
            create();
            Err(Failure::Gpu)
        });
        assert_eq!((result, tried, created), (Err(Failure::Gpu), vec![Renderer::Wgpu], 1));
    }

    #[test]
    fn only_gpu_errors_on_macos_with_no_renderer_chosen_fall_back() {
        let tried = |choice, fallback, wgpu| start_with(choice, fallback, wgpu).1;
        // A chosen renderer is kept: wgpu's failure is reported, gl starts on OpenGL directly.
        assert_eq!(tried(Choice::Wgpu, true, wgpu_fails_before_the_app), [Renderer::Wgpu]);
        assert_eq!(tried(Choice::Glow, true, wgpu_fails_before_the_app), [Renderer::Glow]);
        // Without the OpenGL renderer (Windows, Linux) wgpu is the only one, whatever the choice.
        for choice in [Choice::Auto, Choice::Wgpu, Choice::Glow] {
            assert_eq!(tried(choice, false, wgpu_fails_before_the_app), [Renderer::Wgpu], "{choice:?}");
        }
        // No display or a windowing error: OpenGL wouldn't help.
        assert_eq!(tried(Choice::Auto, true, |_| Err(Failure::Other)), [Renderer::Wgpu]);
        // wgpu started: one attempt, one app.
        let started = start_with(Choice::Auto, true, |create| {
            create();
            Ok(())
        });
        assert_eq!(started, (Ok(()), vec![Renderer::Wgpu], 1));
    }

    #[test]
    fn the_variable_names_a_renderer() {
        assert_eq!(Choice::parse("V", None), Choice::Auto);
        assert_eq!(Choice::parse("V", Some("  ")), Choice::Auto);
        assert_eq!(Choice::parse("V", Some("vulkan")), Choice::Auto);
        assert_eq!(Choice::parse("V", Some(" WGPU ")), Choice::Wgpu);
        for gl in ["gl", "OpenGL", "glow"] {
            assert_eq!(Choice::parse("V", Some(gl)), Choice::Glow);
        }
    }
}
