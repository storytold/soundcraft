//! The craft-ui runtime, hosted from SoundCraft's own eframe `App` (craft-libs docs/craft-framework.md, section 2.2).
//! The desktop app calls [`install`] once, [`SoundApp::before_input`] in `raw_input_hook`, [`SoundApp::close_path`]
//! last in `logic`, and [`before_ui`] first in `ui`; the browser build and tests install with [`install_headless`].
//! [`SoundApp::run_framework_dialogs`] runs the framework dialogs after SoundCraft's own UI.
//!
//! The runtime takes Escape, Tab and the clipboard events for the whole window unless one of SoundCraft's own
//! egui widgets has the keyboard. The window's Escape is read with [`escape_pressed`]; the session view is declared
//! to the runtime with [`host_canvas`], which keeps the edit chords and the clipboard events in egui's input for
//! SoundCraft's shortcuts, and Tab while the focused view has work for it. A focused view leaves the keyboard to the
//! shortcuts ([`widget_has_keyboard`]).

use std::sync::{Arc, Mutex, PoisonError};

use craft_behavior::Monitor;
use craft_host::target::ShellInfo;
use craft_host::{AppInfo, Host};
use craft_keymap::{Chord, Key, Mods, Overrides};
use craft_ui::fonts::{I18nScripts, SystemFonts, UiFonts};
use craft_ui::runtime::commands::{CommandInput, CommandSet, NavCommand, QuitCommand};
use craft_ui::runtime::env::{RootEnv, Scale};
use craft_ui::runtime::focus::{EditSet, FocusTarget, KeepKeys, KeyUse};
use craft_ui::runtime::frame::{FrameInput, FrameOutput};
use craft_ui::runtime::keys::{Intent, with_window_intents};
use craft_ui::runtime::overlay::{self, OpenFilter};
use craft_ui::shell::embed::{self, CloseDecision};
use craft_window::system::{DesktopPointer, HeldButtons, WindowSystem};

use crate::SoundApp;

/// Each pass of the root window, first in `App::ui`: hands the runtime the native window it answers the hit test of
/// (Windows) and fits the window to its monitor once.
#[cfg(not(target_arch = "wasm32"))]
pub use craft_ui::shell::embed::before_ui;

/// The scripts of the interface languages, for the font stack.
static SCRIPTS: I18nScripts = I18nScripts;

/// The runtime's first font stack: egui's bundled faces and no installed system fonts. SoundCraft's own definitions
/// ([`crate::fonts::install`]) replace it on the first frame, before anything is drawn.
fn ui_fonts() -> UiFonts<'static> {
    UiFonts::new(&SCRIPTS).system_fonts(SystemFonts::Off)
}

/// `shell` without a system menu bar. SoundCraft builds the Mac's itself, and draws the bar in the window only without one
/// (`SoundApp::native_menu_bar`). Told the shell has one, the shared bar in the window would stay empty.
fn without_system_menu(shell: ShellInfo) -> ShellInfo {
    let caps = shell.caps.difference(craft_host::target::Caps::NATIVE_MENU_BAR);
    shell.caps(caps)
}

/// The mouse button a scripted press holds, shared with the installed [`ScriptedWindows`].
#[derive(Clone, Default)]
struct ScriptedButton(Arc<Mutex<HeldButtons>>);

/// The window system with the scripted button added to the ones the system reports down. The runtime releases a pressed
/// button the system reports up, and no real button is down during `ui.drag`: without this the drag ends one frame
/// after its press.
struct ScriptedWindows {
    system: Arc<dyn WindowSystem>,
    scripted: ScriptedButton,
}

impl WindowSystem for ScriptedWindows {
    fn desktop_pointer(&self) -> Option<[f32; 2]> {
        self.system.desktop_pointer()
    }
    fn desktop_pointer_sample(&self) -> Option<DesktopPointer> {
        self.system.desktop_pointer_sample()
    }
    fn buttons_held(&self) -> Option<HeldButtons> {
        let mut held = self.system.buttons_held()?;
        held.insert(*self.scripted.0.lock().unwrap_or_else(PoisonError::into_inner));
        Some(held)
    }
    fn discard_marked_text(&self) -> bool {
        self.system.discard_marked_text()
    }
    fn command_held(&self) -> Option<bool> {
        self.system.command_held()
    }
    fn key_held(&self, name: &str) -> Option<bool> {
        self.system.key_held(name)
    }
    fn app_active(&self) -> Option<bool> {
        self.system.app_active()
    }
    fn monitors(&self) -> Vec<Monitor> {
        self.system.monitors()
    }
}

/// Tells the runtime which mouse button a scripted gesture holds from now on; `None` once it holds none.
pub(crate) fn hold_scripted_button(ctx: &egui::Context, button: Option<egui::PointerButton>) {
    let held = match button {
        None => HeldButtons::NONE,
        Some(egui::PointerButton::Primary) => HeldButtons::PRIMARY,
        Some(egui::PointerButton::Secondary) => HeldButtons::SECONDARY,
        Some(egui::PointerButton::Middle) => HeldButtons::MIDDLE,
        Some(egui::PointerButton::Extra1) => HeldButtons::EXTRA1,
        Some(egui::PointerButton::Extra2) => HeldButtons::EXTRA2,
    };
    if let Some(scripted) = ctx.data(|d| d.get_temp::<ScriptedButton>(egui::Id::NULL)) {
        *scripted.0.lock().unwrap_or_else(PoisonError::into_inner) = held;
    }
}

/// Desktop windows send held Enter, Space and Escape presses with `repeat: false`, and egui marks repeats only after
/// Craft's runtime has copied raw events into `pass_events`. Mark any second press without an intervening release
/// before the runtime reads the raw input, so held keys never confirm destructive dialogs. egui is told that the key is
/// down too: it never saw a first press a shared control took, and would take the next one for a fresh press, which
/// runs a shortcut or closes a window behind the dialog the key has just answered. The keys are held on one keyboard,
/// not per window: a dialog in its own window closes on the press, and the repeats come up in the window behind it.
#[derive(Default)]
struct ConfirmKeyRepeats {
    held: [bool; 3],
}

impl egui::Plugin for ConfirmKeyRepeats {
    fn debug_name(&self) -> &'static str {
        "soundcraft.confirm_key_repeats"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if !input.focused && input.viewports.values().all(|v| v.focused == Some(false)) {
            *self = Self::default();
        }
        let mut seen = [false; 3];
        for event in &mut input.events {
            match event {
                egui::Event::WindowFocused(false) => *self = Self::default(),
                egui::Event::Key { key, pressed, repeat, .. } => {
                    let index = match key {
                        egui::Key::Enter => 0,
                        egui::Key::Space => 1,
                        egui::Key::Escape => 2,
                        _ => continue,
                    };
                    if *pressed && self.held[index] {
                        *repeat = true;
                        // egui has yet to read this batch. Only restore a press from an earlier frame.
                        if !seen[index] {
                            ctx.input_mut_for(input.viewport_id, |i| i.keys_down.insert(*key));
                        }
                    }
                    seen[index] = true;
                    self.held[index] = *pressed;
                }
                _ => {}
            }
        }
    }
}

/// Per-viewport snapshot of whether a Craft popup sits above an open egui popup, recorded while that viewport is
/// current so `input_hook` decides for `input.viewport_id` even when egui has not switched the current viewport yet
/// (as for the separate Mix window, whose pass runs inside the main window's).
#[derive(Clone, Copy, Default)]
struct ViewportOverlayState {
    top_popup: Option<egui::Id>,
    active: bool,
    space_activates: bool,
    /// A check box or radio button has the keyboard, and no popup is over another ([`tick_box_focused`]).
    tick_box: bool,
}

#[derive(Clone, Default)]
struct PendingEndPass {
    top_popup: Option<egui::Id>,
    pre_focus: Option<egui::Id>,
    pre_rec: Option<craft_ui::runtime::focus::StopRec>,
}

#[derive(Default)]
struct OverlayOverPopupShared {
    viewports: std::collections::HashMap<egui::ViewportId, ViewportOverlayState>,
    pending_end: std::collections::HashMap<egui::ViewportId, PendingEndPass>,
    pending_escape_close: std::collections::HashMap<egui::ViewportId, egui::Id>,
    closed_this_pass: std::collections::HashMap<egui::ViewportId, (egui::Id, u64)>,
}

/// While an egui popup is open underneath one of Craft's own popups (such as a text field's right-click edit menu
/// opened inside a preset popup), Craft's key stage marks `foreign` for the underlying egui popup and leaves plain
/// Escape and Enter in egui's input. That lets Escape dismiss both layers together (losing typed edits) and keeps
/// Enter from activating the focused Craft menu row.
///
/// Registered after [`ConfirmKeyRepeats`] and before Craft's input hook, this decides from the stored state of
/// `input.viewport_id`, queues plain Escape to close the top Craft popup once that viewport is current (via
/// [`OverlayOverPopupPass`]), and rewrites a fresh plain Enter on a Space-activatable Craft stop to Space so Craft
/// executes the row cleanly without closing or submitting the underlying egui popup.
///
/// Enter on a focused check box or radio button becomes a whole Space press too, popup or not ([`tick_box_focused`]).
#[derive(Default)]
struct OverlayOverPopupKeys {
    shared: Arc<Mutex<OverlayOverPopupShared>>,
    /// Viewports where a fresh plain Enter press was rewritten to Space, so its matching release rewrites too and
    /// leaves neither Craft nor egui thinking Space is still held.
    enter_as_space: std::collections::HashSet<egui::ViewportId>,
    /// Viewports where a fresh plain Escape press closed the top Craft popup, so repeats of that same held Escape
    /// cannot also dismiss the underlying egui popup.
    swallowed_escape: std::collections::HashSet<egui::ViewportId>,
}

impl egui::Plugin for OverlayOverPopupKeys {
    fn debug_name(&self) -> &'static str {
        "soundcraft.overlay_over_popup_keys"
    }

    fn input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        let viewport = input.viewport_id;
        if !input.focused && input.viewports.values().all(|v| v.focused == Some(false)) {
            self.enter_as_space.clear();
            self.swallowed_escape.clear();
        }
        let state = self.shared.lock().unwrap_or_else(PoisonError::into_inner).viewports.get(&viewport).copied().unwrap_or_default();
        let mut close_escape = false;
        let mut space_ends = false;

        input.events.retain_mut(|event| {
            match event {
                egui::Event::WindowFocused(false) => {
                    self.enter_as_space.remove(&viewport);
                    self.swallowed_escape.remove(&viewport);
                    return true;
                }
                egui::Event::Key { key: egui::Key::Space, pressed: false, .. } => {
                    self.enter_as_space.remove(&viewport);
                    return true;
                }
                egui::Event::Key { key: egui::Key::Escape, pressed, repeat, modifiers, .. } => {
                    if !*pressed {
                        self.swallowed_escape.remove(&viewport);
                        return true;
                    }
                    if *repeat && self.swallowed_escape.contains(&viewport) {
                        return false;
                    }
                    if state.active && modifiers.is_none() {
                        if !*repeat {
                            close_escape = true;
                            self.swallowed_escape.insert(viewport);
                        }
                        return false;
                    }
                }
                egui::Event::Key { key: key @ egui::Key::Enter, physical_key, pressed, repeat, modifiers } => {
                    if !*pressed {
                        if self.enter_as_space.remove(&viewport) {
                            *key = egui::Key::Space;
                            *physical_key = None;
                        }
                        return true;
                    }
                    if *repeat && self.enter_as_space.contains(&viewport) {
                        return false;
                    }
                    if state.space_activates && modifiers.is_none() {
                        if *repeat {
                            return false;
                        }
                        *key = egui::Key::Space;
                        *physical_key = None;
                        self.enter_as_space.insert(viewport);
                        return true;
                    }
                    if state.tick_box && modifiers.is_none() {
                        if *repeat {
                            return false;
                        }
                        *key = egui::Key::Space;
                        *physical_key = None;
                        space_ends = true;
                    }
                }
                _ => {}
            }
            true
        });
        // Space goes up in the same batch: the focus may move while Enter is held, and its repeats then go there.
        if space_ends {
            let modifiers = egui::Modifiers::NONE;
            input.events.push(egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed: false, repeat: false, modifiers });
        }
        if close_escape && let Some(top) = state.top_popup {
            let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            shared.pending_escape_close.insert(viewport, top);
            shared.viewports.remove(&viewport);
        }
    }

    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        // Runs before Craft's `RuntimePlugin::on_end_pass`, while both `ctx.viewport_id()` and Craft's
        // `pass::current_viewport(ctx)` still name this viewport. Capture the overlay and pre-`focus::end` focus
        // stop here; [`OverlayOverPopupPass::on_end_pass`] finishes the snapshot once `focus::end` has settled.
        let ctx = ui.ctx();
        let viewport = ctx.viewport_id();
        let pass = ctx.cumulative_pass_nr();
        let closed = self.shared.lock().unwrap_or_else(PoisonError::into_inner).closed_this_pass.get(&viewport).copied();
        let top_popup = craft_top_popup(ctx).filter(|&id| closed != Some((id, pass)));
        let pre_focus = ctx.memory(|m| m.focused());
        let pre_rec = if top_popup.is_some() || egui::Popup::is_any_open(ctx) { craft_ui::runtime::focus::focused_rec(ctx) } else { None };
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).pending_end.insert(viewport, PendingEndPass { top_popup, pre_focus, pre_rec });
    }
}

fn craft_top_popup(ctx: &egui::Context) -> Option<egui::Id> {
    overlay::top(ctx).filter(|&id| {
        overlay::entry(ctx, id).is_some_and(|layer| {
            layer.rank == overlay::Rank::Popup && matches!(layer.keys, craft_behavior::OwnerClass::Menu | craft_behavior::OwnerClass::PassivePopup)
        })
    })
}

/// On the first pass a Craft popup draws, `overlay::top` still holds the previous pass's stack until
/// `Context::end_pass` advances `cumulative_pass_nr`. Identify that newly opened Craft popup from the focused stop's
/// root Foreground layer (excluding egui popups and modal layers) so the very next pass's `input_hook` handles Escape
/// and Enter without waiting for an extra idle pass.
fn focused_craft_popup_layer(ctx: &egui::Context, focused_id: egui::Id) -> Option<egui::Id> {
    let mut layer = ctx.viewport(|v| v.this_pass.widgets.get(focused_id).map(|w| w.layer_id))?;
    let (root, is_modal) = ctx.memory(|m| {
        let areas = m.areas();
        while let Some(parent) = areas.parent_layer(layer) {
            layer = parent;
        }
        (layer, m.top_modal_layer() == Some(layer))
    });
    (root.order == egui::Order::Foreground && !is_modal && !egui::Popup::is_id_open(ctx, root.id)).then_some(root.id)
}

/// The keys held at each scroll event of one viewport's batch, in order, from before Craft's input hook to after it.
///
/// Craft counts a whole swipe with the keys it began with. SoundCraft's tracks follow the keys as they change: Shift in
/// the middle of a swipe pans the timeline, and Cmd or Ctrl zooms it. The tracks decide for themselves what a swipe's
/// inertia keeps.
#[derive(Clone, Default)]
struct WheelKeys(Arc<Mutex<Vec<egui::Modifiers>>>);

/// The modifiers of the scroll events in `input`.
fn wheel_modifiers(input: &mut egui::RawInput) -> impl Iterator<Item = &mut egui::Modifiers> {
    input.events.iter_mut().filter_map(|event| if let egui::Event::MouseWheel { modifiers, .. } = event { Some(modifiers) } else { None })
}

/// Notes [`WheelKeys`]; registered before Craft's input hook.
struct NoteWheelKeys(WheelKeys);

impl egui::Plugin for NoteWheelKeys {
    fn debug_name(&self) -> &'static str {
        "soundcraft.note_wheel_keys"
    }

    fn input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner) = wheel_modifiers(input).map(|held| *held).collect();
    }
}

/// Gives egui and the app the noted [`WheelKeys`] back; registered after Craft's input hook.
struct KeepWheelKeys(WheelKeys);

impl egui::Plugin for KeepWheelKeys {
    fn debug_name(&self) -> &'static str {
        "soundcraft.keep_wheel_keys"
    }

    fn input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        let noted = std::mem::take(&mut *self.0.0.lock().unwrap_or_else(PoisonError::into_inner));
        // A batch whose scroll events Craft added to or dropped from keeps Craft's keys: the noted ones have no place.
        if wheel_modifiers(input).count() == noted.len() {
            for (modifiers, held) in wheel_modifiers(input).zip(noted) {
                *modifiers = held;
            }
        }
    }
}

/// Whether a check box or radio button of this viewport has the keyboard. Craft's answer Space alone and leave Enter to
/// the dialog's default button. SoundCraft's answer Enter too, as its buttons do: its panels have
/// no default button, and its older dialogs press theirs only when no control has the keyboard.
fn tick_box_focused(ctx: &egui::Context) -> bool {
    use craft_ui::contract::Component;
    const KEYS: craft_ui::runtime::focus::KeyUse = <craft_ui::choice::Checkbox<'static> as Component>::KEYS;
    craft_ui::runtime::focus::focused_rec(ctx).is_some_and(|rec| !rec.stop.host && !rec.stop.text && rec.stop.keys == KEYS)
}

/// Companion to [`OverlayOverPopupKeys`], registered after Craft's runtime plugin so `on_begin_pass` runs once Craft
/// has pushed this viewport onto its running pass stack and `on_end_pass` sees egui's post-`focus::end` state.
struct OverlayOverPopupPass {
    shared: Arc<Mutex<OverlayOverPopupShared>>,
}

impl egui::Plugin for OverlayOverPopupPass {
    fn debug_name(&self) -> &'static str {
        "soundcraft.overlay_over_popup_pass"
    }

    fn on_begin_pass(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx();
        let viewport = ctx.viewport_id();
        let pending = self.shared.lock().unwrap_or_else(PoisonError::into_inner).pending_escape_close.remove(&viewport);
        if let Some(top) = pending {
            let target = craft_top_popup(ctx).unwrap_or(top);
            overlay::request_close(ctx, target, overlay::CloseReason::Escape);
            self.shared.lock().unwrap_or_else(PoisonError::into_inner).closed_this_pass.insert(viewport, (target, ctx.cumulative_pass_nr()));
        }
    }

    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        // Runs after Craft's `RuntimePlugin::on_end_pass` (`focus::end`), while `ctx.viewport_id()` still names this
        // viewport so `Popup::is_any_open`, `text_edit_focused`, and `memory().focused()` reflect the settled state.
        let ctx = ui.ctx();
        let viewport = ctx.viewport_id();
        let pass = ctx.cumulative_pass_nr();
        let (pending, closed) = {
            let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            (shared.pending_end.remove(&viewport).unwrap_or_default(), shared.closed_this_pass.get(&viewport).copied())
        };
        let popup_and_not_text = egui::Popup::is_any_open(ctx) && !ctx.text_edit_focused();
        let post_focus = ctx.memory(|m| m.focused());
        let focused = if !popup_and_not_text {
            None
        } else if post_focus == pending.pre_focus {
            pending.pre_rec
        } else if viewport == egui::ViewportId::ROOT {
            craft_ui::runtime::focus::focused_rec(ctx)
        } else {
            None
        };
        let top_popup = pending.top_popup.or_else(|| {
            if !popup_and_not_text || focused.as_ref().is_some_and(|rec| rec.stop.host || rec.stop.text) {
                return None;
            }
            focused_craft_popup_layer(ctx, post_focus?).filter(|&id| closed != Some((id, pass)))
        });
        let active = popup_and_not_text && top_popup.is_some() && focused.as_ref().is_none_or(|rec| !rec.stop.text);
        let space_activates = active && focused.is_some_and(|rec| !rec.stop.host && rec.stop.keys.activate.space());
        let tick_box = !active && tick_box_focused(ctx);
        self.shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .viewports
            .insert(viewport, ViewportOverlayState { top_popup, active, space_activates, tick_box });
    }
}

pub(crate) fn install_with(ctx: &egui::Context, shell: ShellInfo, system: Arc<dyn WindowSystem>) -> Result<(), String> {
    let shell = without_system_menu(shell);
    let scripted = ScriptedButton::default();
    ctx.data_mut(|d| d.insert_temp(egui::Id::NULL, scripted.clone()));
    let windows = Arc::new(ScriptedWindows { system, scripted });
    let spec = craft_ui::InstallSpec::new(shell, windows).app_id(crate::os_window::app_id());
    let overlay_keys = Arc::new(Mutex::new(OverlayOverPopupShared::default()));
    let wheel_keys = WheelKeys::default();
    ctx.add_plugin(ConfirmKeyRepeats::default());
    ctx.add_plugin(NoteWheelKeys(wheel_keys.clone()));
    #[cfg(target_os = "macos")]
    ctx.add_plugin(crate::os_dialog::Escape::default());
    ctx.add_plugin(OverlayOverPopupKeys { shared: Arc::clone(&overlay_keys), ..OverlayOverPopupKeys::default() });
    let result = embed::install(ctx, spec, &ui_fonts()).map(drop).map_err(|error| format!("the UI runtime could not be installed: {error}"));
    if result.is_ok() {
        ctx.add_plugin(OverlayOverPopupPass { shared: overlay_keys });
        ctx.add_plugin(KeepWheelKeys(wheel_keys));
    }
    result
}

/// Installs the runtime on the desktop window's context, once, before the first pass. `forced_x11` when the app
/// opens its window through XWayland. SoundCraft keeps the system's title bar on every platform.
#[cfg(not(target_arch = "wasm32"))]
pub fn install(ctx: &egui::Context, forced_x11: bool) -> Result<(), String> {
    use craft_host::target::Backend;
    let backend = if forced_x11 { Backend::X11 } else { Backend::from_env() };
    install_with(ctx, ShellInfo::default().backend(backend), Arc::new(craft_window::system::SystemWindows))
}

/// Installs the runtime on a context with no native window of its own: the browser build's canvas and test windows.
/// The shell takes egui's OS, which a browser sets from its user agent, so a Mac browser shows and takes Cmd keys.
pub fn install_headless(ctx: &egui::Context) {
    use craft_host::target::Os;
    use egui::os::OperatingSystem;
    let os = match ctx.os() {
        OperatingSystem::Mac | OperatingSystem::IOS => Os::Mac,
        OperatingSystem::Windows => Os::Windows,
        OperatingSystem::Nix | OperatingSystem::Android | OperatingSystem::Unknown => Os::Linux,
    };
    if let Err(error) = install_with(ctx, ShellInfo::default().os(os), Arc::new(craft_window::system::NoWindows)) {
        log::warn!("{error}");
    }
}

/// [`install_headless`] as on Linux, for tests of keys and menus a Mac has in another form: its bar takes no F10 or Alt.
#[doc(hidden)]
pub fn install_headless_linux(ctx: &egui::Context) {
    ctx.set_os(egui::os::OperatingSystem::Nix);
    install_headless(ctx);
}

/// Who SoundCraft is to the framework's dialogs (the update dialogs show its name and icon).
pub(crate) fn host() -> Arc<Host> {
    Arc::new(
        Host::builder(AppInfo { id: "soundcraft", name: "SoundCraft", version: env!("CARGO_PKG_VERSION") })
            .app_icon(craft_host::AppIconSource::new(include_bytes!("../../../assets/app-icon/hicolor/128x128/apps/ai.storyteller.soundcraft.png")))
            .build(),
    )
}

/// The runtime's default keys SoundCraft's own shortcuts use: F6 and Shift+F6 move between panes by default, and F6
/// is the Trim tool in SoundCraft; Cmd+Q (Ctrl+Q) is the runtime's Quit, and SoundCraft quits through its own
/// `app.quit`, which keeps its recording and recovery rules. Overrides are keyed by command id, which the command set
/// gives.
fn app_overrides() -> Overrides {
    let mut overrides = Overrides::new();
    overrides.insert(NavCommand::NextPane.id(), Vec::new());
    overrides.insert(NavCommand::PreviousPane.id(), Vec::new());
    overrides.insert(QuitCommand::Quit.id(), Vec::new());
    overrides
}

/// The one override set the runtime gets: the app's own ([`app_overrides`]) and, by command id, the keys of every
/// command whose shortcut a person changed in Setup › Keyboard Shortcuts (#2080), or lost to such a change. So the
/// palette shows the keys in force, and a runtime default yields to a command that was given its chord. Built again
/// only when the changes are other ones.
pub(crate) fn command_overrides(changed: &crate::keymap::Rebinds, mac: bool) -> Arc<Overrides> {
    crate::keymap::on_platform(mac, || command_overrides_current(changed, mac))
}

fn command_overrides_current(changed: &crate::keymap::Rebinds, mac: bool) -> Arc<Overrides> {
    type Built = Option<(crate::keymap::Rebinds, bool, Arc<Overrides>)>;
    thread_local!(static BUILT: std::cell::RefCell<Built> = const { std::cell::RefCell::new(None) });
    BUILT.with_borrow_mut(|built| {
        if let Some((_, _, overrides)) = built.as_ref().filter(|(from, on_mac, _)| from == changed && *on_mac == mac) {
            return Arc::clone(overrides);
        }
        let mut overrides = app_overrides();
        if !changed.0.is_empty() {
            let defaults = crate::keymap::Rebinds::default();
            for (id, _, _, _) in crate::keymap::commands() {
                let now = changed.shortcut_on(id, mac);
                if now != defaults.shortcut_on(id, mac) {
                    let text = now.map(|s| crate::shortcuts::shortcut_label(&s, mac)).filter(|s| craft_keymap::Binding::parse(s).is_ok());
                    overrides.insert(id, text.into_iter().collect());
                }
            }
        }
        let overrides = Arc::new(overrides);
        *built = Some((changed.clone(), mac, Arc::clone(&overrides)));
        overrides
    })
}

impl SoundApp {
    /// The framework's part of `App::raw_input_hook`, once per frame before the first pass: takes what the runtime
    /// gathered since the last frame and gives the coming passes the root values (theme and its mode, interface scale).
    /// `raw` is the frame's input, as the hook is given it.
    pub fn before_input(&mut self, ctx: &egui::Context, raw: &egui::RawInput) {
        let mac = ctx.os().is_mac();
        let modal = crate::os_dialog::take_modal(ctx);
        crate::os_dialog::block_main_window(ctx, modal.is_some());
        // The palette `logic` applies after this hook, decided as it decides it: `is_light()` still names the last
        // frame's, so a switch would reach craft-ui's chrome one frame after SoundCraft's own painting. Follow System
        // reads the OS theme from this frame's input, which `logic` sees once egui begins the pass; the context still
        // holds the last frame's.
        // Read once for the whole frame: the desktop's setting (when the input reports no theme) may change between two
        // reads, and the root and `logic` must not decide on different values. Only Follow System asks the desktop (on
        // Linux that starts a watcher); Dark and Light leave nothing for `logic` to reuse.
        let os = (self.ui.theme == crate::theme::ThemeMode::System).then(|| crate::theme::os_theme(ctx, raw.system_theme));
        self.frame_os_theme = os.map(|os| (ctx.cumulative_frame_nr(), os));
        let light = crate::theme::wants_light(self.ui.theme, os.flatten());
        // The same goes for the custom look: put it in force before the root takes the theme.
        self.sync_look();
        embed::before_input(ctx, |output| self.frame_input(output, mac, light, modal));
    }

    /// The root values of this frame. SoundCraft registers its commands with the runtime (keys stay SoundCraft's own),
    /// so the command palette lists them and the menu bar leaves their Alt+letter chords alone; of the output it acts
    /// only on the menu bar's picked rows (`menubar::take_fired`), and it lets the runtime toggle no chrome. The
    /// interface scale is the one SoundCraft applied last (`extra_windows`), so the runtime's zoom and SoundCraft's agree.
    /// A modal dialog in a window of its own (`os_dialog`) blocks the app's other windows.
    fn frame_input(&mut self, output: FrameOutput, mac: bool, light: bool, modal: Option<egui::ViewportId>) -> FrameInput {
        crate::keymap::set_platform(mac);
        crate::keymap::sync(&self.ui.shortcuts);
        crate::menubar::take_fired(self, &output.fired);
        self.end_agent_input();
        let mode = if light { craft_theme::Mode::Light } else { craft_theme::Mode::Dark };
        // SoundCraft zooms with Cmd/Ctrl+scroll itself, so a smooth Ctrl+wheel stays a wheel event. craft-ui's widgets
        // take SoundCraft's own theme, so they draw with its colours in both modes. Escape leaves focused fields outside
        // closing dialogs so floating tool windows close on the next Escape instead of staying trapped in a field.
        let mut root = RootEnv::new()
            .library_theme(crate::theme::shared_theme())
            .mode(mode)
            .scale(Scale::new(self.extra.applied_scale()))
            .ctrl_wheel_pinch(false);
        root.escape_leaves_fields = true;
        let host = Arc::clone(&self.framework_host);
        let overrides = command_overrides(&self.ui.shortcuts, mac);
        let states = crate::menubar::edit_states(self);
        let mut commands = CommandInput::new().overrides(overrides).states(states);
        if let Some(catalog) = crate::palette::catalog(mac) {
            commands = commands.catalog(catalog);
        }
        FrameInput::new(root).commands(commands).host(host).app_modal(modal)
    }

    /// Whether a native background clip export is currently running.
    pub fn clip_export_busy(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.clip_export.busy()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// Wait for any running native clip export worker to finish writing before process exit.
    pub fn wait_for_clip_export(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.clip_export.wait_for_export();
    }

    /// The framework's part of `App::logic`, after SoundCraft's own: the root window's close path. A close the app
    /// asked for itself goes through. One during a pass is refused, and the take goes on. Otherwise unsaved changes hold
    /// the window open while Save Changes asks, and its answer quits the app.
    pub fn close_path(&mut self, ctx: &egui::Context) {
        embed::logic(ctx, || {
            #[cfg(not(target_arch = "wasm32"))]
            {
                if self.clip_export.defer_close() {
                    // The export will send a single close when it finishes. Keep any approval
                    // bound to the document Quit saw, even if another close callback arrives.
                    self.quit_requested = false;
                    return CloseDecision::Hold;
                }
                if self.clip_export.needs_quit_snapshot() {
                    self.finish_waiting_pass();
                    self.apply_last_editor_edits();
                }
                if let Some(approved) = self.clip_export.take_deferred_approval(&self.engine, self.doc_epoch) {
                    self.quit_requested = approved && self.editor_states.is_empty() && self.editor_instrument_params.is_empty();
                }
            }
            if crate::bounce::defer_close(self) {
                return CloseDecision::Hold;
            }
            if self.quit_requested {
                return CloseDecision::Close;
            }
            if crate::menus::refuse_while_recording(self, "app.quit").is_some()
                || crate::dialogs::ask_to_save(self, "app.quit", &serde_json::json!({}))
            {
                CloseDecision::Hold
            } else {
                CloseDecision::Close
            }
        });
    }

    /// The framework dialogs open on [`SoundApp::framework_dialogs`], once per pass after SoundCraft's own UI.
    pub(crate) fn run_framework_dialogs(&mut self, ui: &mut egui::Ui) {
        self.framework_dialogs.run(ui);
        crate::dialogs::setup_forms::release_turned_down(self, ui.ctx());
        // A setup form's OK runs its command in the pass that pressed it.
        crate::dialogs::setup_forms::finish(self);
        crate::panels::keyboard_shortcuts::finish(self);
        crate::dialogs::wake_due_place_takes(self, ui.ctx());
    }
}

/// The edit-mode keys (Alt+1 to Alt+4, Pro Tools' Shuffle, Slip, Spot and Grid) the session view claims, so Alt-code
/// entry leaves them to SoundCraft's shortcuts.
const EDIT_MODE_KEYS: [Chord; 4] =
    [Chord::new(Mods::ALT, Key::Num1), Chord::new(Mods::ALT, Key::Num2), Chord::new(Mods::ALT, Key::Num3), Chord::new(Mods::ALT, Key::Num4)];

/// The widget of the session view: the Edit window's tracks and timeline (`edit`) or the Mix window's strips.
pub fn session_view_id(edit: bool) -> egui::Id {
    egui::Id::unique(("soundcraft-session-view", edit))
}

/// Declares the session view `id`, drawn in this pass, as the window's document canvas. With nothing focused it is
/// the window's key target: the edit chords, the clipboard events and the edit-mode keys stay in egui's input for
/// SoundCraft's shortcuts, as do the arrows, Enter and the page keys. Tab and Shift+Tab stop at the view; with
/// `keeps_tab` and `keeps_shift_tab` the focused view keeps each in egui's input, else it moves on from it. The Shift of
/// the press itself counts, also when it changed in the same frame.
pub(crate) fn host_canvas(ctx: &egui::Context, id: egui::Id, (keeps_tab, keeps_shift_tab): (bool, bool)) {
    const KEYS: KeyUse = KeyUse::CANVAS.with_edits(EditSet::ALL).with_claims(&EDIT_MODE_KEYS);
    let keys = if keeps_tab { KEYS.with_keep(KeepKeys::Tab) } else { KEYS };
    let keys = if keeps_shift_tab { keys } else { keys.with_shift_tab_leaves() };
    craft_ui::runtime::focus::host_canvas(ctx, id, keys);
}

/// Gives the session view `id`, declared in this pass, the keyboard focus.
pub(crate) fn focus_session_view(ctx: &egui::Context, id: egui::Id) {
    craft_ui::runtime::focus::request(ctx, FocusTarget::Id(id));
}

/// Whether a widget other than the session view has the keyboard. A focused session view leaves it to SoundCraft's
/// shortcuts, as with nothing focused.
pub(crate) fn widget_has_keyboard(ctx: &egui::Context) -> bool {
    ctx.memory(|memory| memory.focused()).is_some_and(|focused| ![true, false].map(session_view_id).contains(&focused))
}

/// Whether a modal dialog, SoundCraft's, egui's or the framework's, or an egui menu or popup is up. A framework menu
/// holds the focus in its own layer.
pub(crate) fn overlay_open(app: &SoundApp, ctx: &egui::Context) -> bool {
    egui::Popup::is_any_open(ctx) || app.dialogs.open.is_some() || dialog_open(app, ctx)
}

/// Whether a dialog, Preferences, the search or another modal is up; a popup, such as a menu or a list, is not,
/// nor is a dialog that floats beside the session.
pub(crate) fn dialog_open(app: &SoundApp, ctx: &egui::Context) -> bool {
    app.dialogs.open.as_ref().is_some_and(|d| !d.floats()) || app.ui.show_preferences || app.ui.show_search || modal_open(ctx)
}

/// Whether a Craft menu or choice list was open in the previous pass; a dock flyout is not counted.
pub(crate) fn craft_popup_open(ctx: &egui::Context) -> bool {
    use craft_behavior::OwnerClass;
    overlay::open_popups(ctx)
        .into_iter()
        .any(|(id, ..)| overlay::entry(ctx, id).is_some_and(|layer| matches!(layer.keys, OwnerClass::Menu | OwnerClass::PassivePopup)))
}

/// Whether an egui popup or a Craft menu or choice list is open.
pub(crate) fn any_popup_open(ctx: &egui::Context) -> bool {
    egui::Popup::is_any_open(ctx) || craft_popup_open(ctx)
}

/// Whether a modal, egui's or the framework's, is up.
pub(crate) fn modal_open(ctx: &egui::Context) -> bool {
    ctx.memory(|memory| memory.top_modal_layer()).is_some() || overlay::any_open(ctx, OpenFilter::Modal)
}

/// Whether SoundCraft waits for an answer in a dialog that holds back everything behind it. Menus, popups and the
/// tool windows that leave the rest usable are none. A bounce counts from its start, a pass before its progress shows.
pub(crate) fn question_open(app: &SoundApp, ctx: &egui::Context) -> bool {
    app.dialogs.open.as_ref().is_some_and(|d| !d.floats())
        || crate::bounce::under_way(app)
        || app.ui.show_preferences
        || app.ui.show_search
        || ctx.memory(|memory| memory.top_modal_layer()).is_some()
        || overlay::any_open(ctx, OpenFilter::Modal)
}

/// Whether Escape was pressed in this pass: from egui while one of SoundCraft's own widgets or popups has the
/// keyboard, otherwise the window's cancel, which the runtime routes to no component. Leaves it for later readers.
pub(crate) fn escape_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(egui::Key::Escape)) || window_cancel_pending(ctx)
}

/// Takes this pass's Escape, if there is one, so nothing that reads it later acts on it too.
pub(crate) fn take_escape(ctx: &egui::Context) -> bool {
    let from_egui = ctx.input_mut(|i| {
        let before = i.events.len();
        i.events.retain(|e| !matches!(e, egui::Event::Key { key: egui::Key::Escape, pressed: true, .. }));
        i.events.len() != before
    });
    with_window_intents(ctx, false, |intents| intents.take(Intent::Cancel)) || from_egui
}

/// Whether the window's cancel (an Escape while nothing has framework focus) is there and untaken.
fn window_cancel_pending(ctx: &egui::Context) -> bool {
    let mut pending = false;
    with_window_intents(ctx, false, |intents| {
        pending = intents.untaken(&Intent::Cancel);
        false
    });
    pending
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dialog in its own window closes on the Enter that answers it, with the key still down. The repeats then come
    /// up in the window behind it, where they must not count as a new press.
    #[test]
    fn a_key_held_since_another_window_took_it_is_a_repeat() {
        let ctx = egui::Context::default();
        install_headless(&ctx);
        let dialog = egui::ViewportId::from_hash_of("dialog");
        let enter = || egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        let input = |window: egui::ViewportId, front: egui::ViewportId| egui::RawInput {
            viewport_id: window,
            viewports: [egui::ViewportId::ROOT, dialog]
                .map(|of| {
                    (
                        of,
                        egui::ViewportInfo {
                            parent: (of != egui::ViewportId::ROOT).then_some(egui::ViewportId::ROOT),
                            focused: Some(of == front),
                            ..Default::default()
                        },
                    )
                })
                .into_iter()
                .collect(),
            focused: window == front,
            events: vec![enter()],
            ..Default::default()
        };
        let repeats = |ui: &egui::Ui| {
            ui.input(|i| {
                i.events
                    .iter()
                    .find_map(|e| if let egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat, .. } = e { Some(*repeat) } else { None })
            })
        };
        let mut seen = [None; 2];
        let mut out = ctx.run_ui(input(dialog, dialog), |ui| seen[0] = repeats(ui));
        out.textures_delta.clear();
        // The dialog's window is gone, so it never hears that it lost the focus.
        let mut out = ctx.run_ui(input(egui::ViewportId::ROOT, egui::ViewportId::ROOT), |ui| seen[1] = repeats(ui));
        out.textures_delta.clear();
        assert_eq!(seen, [Some(false), Some(true)], "the press in the dialog, then its repeat in the main window");
    }

    #[test]
    fn clearing_preferences_leaves_identify_sync_point_unbound_on_macos() {
        for host_mac in [false, true] {
            crate::keymap::on_platform(host_mac, || {
                let mut changed = crate::keymap::Rebinds::default();
                let mut dialog = changed.shared(true);
                assert!(dialog.clear(&"setup.preferences".into()));
                changed.follow(&dialog);
                let mac = command_overrides(&changed, true);
                assert_eq!(mac.get("setup.preferences"), Some(&[][..]));
                assert_eq!(mac.get("clip.identify_sync_point"), None);
                let pc = command_overrides(&changed, false);
                assert_eq!(pc.get("setup.preferences"), None);
                assert_eq!(pc.get("clip.identify_sync_point"), None);

                let mut taken = crate::keymap::Rebinds::default();
                crate::keymap::on_platform(true, || taken.set("clip.identify_sync_point", Some("Cmd+,")).unwrap());
                let mac = command_overrides(&taken, true);
                assert_eq!(mac.get("setup.preferences"), Some(&[][..]));
                assert_eq!(mac.get("clip.identify_sync_point"), Some(&[crate::shortcuts::shortcut_label("Cmd+,", true)][..]));
            });
        }
    }

    /// The runtime is told of a changed shortcut by the command's id, next to the keys the app itself takes from
    /// the runtime's commands: one set, so neither undoes the other.
    #[test]
    fn a_changed_shortcut_is_in_the_override_set_the_runtime_gets() {
        let unchanged = command_overrides(&crate::keymap::Rebinds::default(), true);
        assert_eq!(unchanged.len(), 3, "only the app's own");
        assert_eq!(unchanged.get(QuitCommand::Quit.id()), Some(&[][..]));

        let save = crate::keymap::default_of("session.save").unwrap();
        let mut changed = crate::keymap::Rebinds::default();
        changed.set("window.shortcuts", Some(save)).unwrap();
        changed.set("session.save_as", None).unwrap();
        let set = command_overrides(&changed, true);
        assert_eq!(set.get("window.shortcuts"), Some(&[save.to_owned()][..]), "the keys it was given");
        assert_eq!(set.get("session.save"), Some(&[][..]), "the command those keys were taken from has none");
        assert_eq!(set.get("session.save_as"), Some(&[][..]), "a cleared shortcut");
        assert_eq!(set.get(NavCommand::NextPane.id()), Some(&[][..]), "the app's own are still there");
        assert_eq!(set.len(), 6);
        // Off macOS the keys are the ones shown there.
        let pc = command_overrides(&changed, false);
        assert_eq!(pc.get("window.shortcuts"), Some(&[crate::shortcuts::shortcut_label(save, false)][..]));
    }

    /// The runtime asks the system through [`ScriptedWindows`], which has to pass on every question: one it doesn't
    /// know gets the answer of a system that can't tell.
    #[test]
    fn the_scripted_windows_pass_on_what_the_system_tells() {
        struct Told;
        impl WindowSystem for Told {
            fn desktop_pointer(&self) -> Option<[f32; 2]> {
                Some([1.0, 2.0])
            }
            fn buttons_held(&self) -> Option<HeldButtons> {
                Some(HeldButtons::NONE)
            }
            fn discard_marked_text(&self) -> bool {
                true
            }
            fn command_held(&self) -> Option<bool> {
                Some(true)
            }
            fn key_held(&self, name: &str) -> Option<bool> {
                Some(name == "Space")
            }
            fn app_active(&self) -> Option<bool> {
                Some(false)
            }
            fn monitors(&self) -> Vec<Monitor> {
                Vec::new()
            }
        }
        let windows = ScriptedWindows { system: Arc::new(Told), scripted: ScriptedButton::default() };
        assert_eq!(windows.desktop_pointer(), Some([1.0, 2.0]));
        assert!(windows.buttons_held().is_some() && windows.discard_marked_text());
        assert_eq!((windows.command_held(), windows.key_held("Space")), (Some(true), Some(true)));
        assert_eq!(windows.app_active(), Some(false), "palettes would stay above other apps");
    }

    /// The bar SoundCraft draws in the window is not left empty for a system menu bar, in a Mac build either.
    #[test]
    fn the_menu_bar_is_in_the_window_on_every_system() {
        use craft_host::target::{Caps, MenuPlacement, Os};
        for os in [Os::Mac, Os::Windows, Os::Linux] {
            let shell = super::without_system_menu(super::ShellInfo::default().os(os).caps(Caps::native(os)));
            assert_eq!(shell.menu(), MenuPlacement::InWindow, "{os:?}");
        }
    }
}
