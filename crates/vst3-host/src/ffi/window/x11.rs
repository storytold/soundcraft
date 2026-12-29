use std::collections::HashSet;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use x11rb::connection::Connection;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, StackMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub const PLATFORM_TYPE: Option<*const c_char> = Some(vst3::Steinberg::kPlatformTypeX11EmbedWindowID);

/// The thread the host registered as its UI thread. A thread name is not identity: any worker
/// can be called "main", while plugin callbacks documented as UI-thread calls must not follow it.
pub fn on_main_thread() -> bool {
    super::on_registered_ui_thread()
}

/// XEMBED messages (freedesktop.org) from the embedder to the window it embeds.
const XEMBED_EMBEDDED_NOTIFY: u32 = 0;
const XEMBED_WINDOW_ACTIVATE: u32 = 1;
const XEMBED_WINDOW_DEACTIVATE: u32 = 2;
/// How often a new child window is asked again for its `_XEMBED_INFO`, which its owner sets after creating it.
const EMBED_TRIES: u8 = 100;

/// A window a plugin put in one of ours.
struct Child {
    host: Window,
    id: Window,
    /// Left to ask for `_XEMBED_INFO`; 0 once it is embedded.
    tries: u8,
    version: Option<u32>,
}

struct X {
    conn: RustConnection,
    root: Window,
    visual: u32,
    background: u32,
    wm_protocols: u32,
    wm_delete: u32,
    net_wm_name: u32,
    utf8: u32,
    /// Windows whose close button was pressed (hidden, not yet destroyed).
    closed: Mutex<HashSet<Window>>,
    xembed: u32,
    xembed_info: u32,
    children: Mutex<Vec<Child>>,
}

/// The process-wide connection, opened on first use (`None` without an X server).
fn x() -> Option<&'static X> {
    static X: OnceLock<Option<X>> = OnceLock::new();
    X.get_or_init(|| match connect() {
        Ok(x) => Some(x),
        Err(e) => {
            log::warn!("vst3: no X11 display for plugin editors: {e}");
            None
        }
    })
    .as_ref()
}

fn connect() -> Result<X, Box<dyn std::error::Error>> {
    let (conn, screen) = x11rb::connect(None)?;
    let s = conn.setup().roots.get(screen).ok_or("no X11 screen")?;
    let (root, visual, background) = (s.root, s.root_visual, s.black_pixel);
    let atom = |name: &[u8]| -> Result<u32, Box<dyn std::error::Error>> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
    Ok(X {
        wm_protocols: atom(b"WM_PROTOCOLS")?,
        wm_delete: atom(b"WM_DELETE_WINDOW")?,
        net_wm_name: atom(b"_NET_WM_NAME")?,
        utf8: atom(b"UTF8_STRING")?,
        root,
        visual,
        background,
        closed: Mutex::new(HashSet::new()),
        xembed: atom(b"_XEMBED")?,
        xembed_info: atom(b"_XEMBED_INFO")?,
        children: Mutex::new(Vec::new()),
        conn,
    })
}

impl X {
    fn closed(&self) -> std::sync::MutexGuard<'_, HashSet<Window>> {
        self.closed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn children(&self) -> std::sync::MutexGuard<'_, Vec<Child>> {
        self.children.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads pending events: a close request hides its window and marks it closed, a window a plugin puts in ours is
    /// embedded, and it learns when ours gets or loses the keyboard.
    fn pump(&self) {
        while let Ok(Some(ev)) = self.conn.poll_for_event() {
            match ev {
                Event::ClientMessage(m) if m.type_ == self.wm_protocols && m.format == 32 && m.data.as_data32().first() == Some(&self.wm_delete) => {
                    let _ = self.conn.unmap_window(m.window);
                    self.closed().insert(m.window);
                }
                Event::CreateNotify(e) => self.children().push(Child { host: e.parent, id: e.window, tries: EMBED_TRIES, version: None }),
                // (a window manager also reparents ours, which is no child of itself)
                Event::ReparentNotify(e) if e.event != e.window => {
                    let mut all = self.children();
                    all.retain(|c| c.id != e.window);
                    if e.parent == e.event {
                        all.push(Child { host: e.parent, id: e.window, tries: EMBED_TRIES, version: None });
                    }
                }
                Event::DestroyNotify(e) => self.children().retain(|c| c.id != e.window && c.host != e.window),
                Event::FocusIn(e) => self.tell_children(e.event, XEMBED_WINDOW_ACTIVATE),
                Event::FocusOut(e) => self.tell_children(e.event, XEMBED_WINDOW_DEACTIVATE),
                _ => {}
            }
        }
        self.embed_children();
        let _ = self.conn.flush();
    }

    /// Tells new child windows that they are embedded. One made for XEMBED (it has `_XEMBED_INFO`: Steinberg's VSTGUI)
    /// stays hidden until then; others show themselves.
    fn embed_children(&self) {
        for c in self.children().iter_mut().filter(|c| c.tries > 0) {
            c.tries -= 1;
            let info = self.conn.get_property(false, c.id, self.xembed_info, AtomEnum::ANY, 0, 2).ok().and_then(|r| r.reply().ok());
            let Some(version) = info.as_ref().and_then(|r| r.value32()?.next()) else { continue };
            (c.tries, c.version) = (0, Some(version));
            self.send_xembed(c.id, XEMBED_EMBEDDED_NOTIFY, c.host, version);
        }
    }

    fn tell_children(&self, host: Window, message: u32) {
        for c in self.children().iter().filter(|c| c.host == host) {
            if let Some(version) = c.version {
                self.send_xembed(c.id, message, 0, version);
            }
        }
    }

    fn send_xembed(&self, to: Window, message: u32, data1: u32, data2: u32) {
        let event = ClientMessageEvent::new(32, to, self.xembed, [x11rb::CURRENT_TIME, message, 0, data1, data2]);
        let _ = self.conn.send_event(false, to, EventMask::NO_EVENT, event);
    }

    /// Fixes the window's size for the window manager (plugins resize through the frame).
    fn size_hints(&self, w: Window, width: u32, height: u32) {
        let (width, height) = (width as i32, height as i32);
        let hints = WmSizeHints { min_size: Some((width, height)), max_size: Some((width, height)), ..WmSizeHints::new() };
        let _ = hints.set_normal_hints(&self.conn, w);
    }
}

fn dims(w: f64, h: f64) -> (u16, u16) {
    (w.clamp(1.0, 16_384.0) as u16, h.clamp(1.0, 16_384.0) as u16)
}

pub struct HostWindow {
    id: Window,
    shown: AtomicBool,
}

impl HostWindow {
    pub fn new(title: &str, w: f64, h: f64) -> Result<HostWindow, String> {
        if !on_main_thread() {
            return Err("not on the main thread".into());
        }
        let x = x().ok_or_else(|| "plugin editors need an X11 display (XWayland on Wayland desktops)".to_string())?;
        let err = |e: &dyn std::fmt::Display| format!("cannot create the editor window: {e}");
        let id = x.conn.generate_id().map_err(|e| err(&e))?;
        let (width, height) = dims(w, h);
        let aux = CreateWindowAux::new()
            .background_pixel(x.background)
            .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_NOTIFY | EventMask::FOCUS_CHANGE);
        x.conn
            .create_window(x11rb::COPY_DEPTH_FROM_PARENT, id, x.root, 0, 0, width, height, 0, WindowClass::INPUT_OUTPUT, x.visual, &aux)
            .map_err(|e| err(&e))?;
        let _ = x.conn.change_property8(PropMode::REPLACE, id, AtomEnum::WM_NAME, AtomEnum::STRING, title.as_bytes());
        let _ = x.conn.change_property8(PropMode::REPLACE, id, x.net_wm_name, x.utf8, title.as_bytes());
        let _ = x.conn.change_property8(PropMode::REPLACE, id, AtomEnum::WM_CLASS, AtomEnum::STRING, b"soundcraft\0Orion-Studio\0");
        let _ = x.conn.change_property32(PropMode::REPLACE, id, x.wm_protocols, AtomEnum::ATOM, &[x.wm_delete]);
        x.size_hints(id, width.into(), height.into());
        // A round trip, so the window exists before the plugin (on its own connection)
        // embeds into it.
        x.conn.get_input_focus().map_err(|e| err(&e))?.reply().map_err(|e| err(&e))?;
        Ok(HostWindow { id, shown: AtomicBool::new(false) })
    }

    /// The window id (for the plug frame's resizes).
    pub fn raw(&self) -> *mut c_void {
        self.id as usize as *mut c_void
    }

    /// X11 windows keep the size the plugin asks for (fixed size hints): user resizes are not
    /// negotiated here yet, so the window takes no sizer and no resize handle.
    pub fn set_sizer(&mut self, _sizer: &std::sync::Arc<super::sizer::ViewSizer>) {}
    pub fn set_resizable(&self, _resizable: bool) {}

    /// The X11 window id the plugin view embeds into (`kPlatformTypeX11EmbedWindowID`).
    pub fn parent(&self) -> *mut c_void {
        self.raw()
    }

    pub fn raise(&self) {
        let Some(x) = x().filter(|_| on_main_thread()) else { return };
        x.closed().remove(&self.id);
        let _ = x.conn.map_window(self.id);
        let _ = x.conn.configure_window(self.id, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
        let _ = x.conn.flush();
        self.shown.store(true, Ordering::Relaxed);
    }

    /// Per-frame service (#1447): only Windows starves editor timers/paints while repaints run.
    pub fn service(&self) {}

    /// The window manager puts the window behind SoundCraft's when that is clicked, so it covers no
    /// question asked there.
    pub fn set_aside(&self, _aside: bool) {}

    /// Whether a picture was asked for in the window itself: no button for it here.
    pub fn picture_asked(&self) -> bool {
        false
    }

    /// What the window shows, the plugin's own window in it included. `None` when it is partly off the screen.
    pub fn picture(&self) -> Option<soundcraft_dsp::WindowPicture> {
        use x11rb::protocol::xproto::ImageFormat;
        let x = x().filter(|_| on_main_thread() && self.is_open())?;
        let size = x.conn.get_geometry(self.id).ok()?.reply().ok()?;
        let image = x.conn.get_image(ImageFormat::Z_PIXMAP, self.id, 0, 0, size.width, size.height, !0).ok()?.reply().ok()?;
        let (width, height) = (usize::from(size.width), usize::from(size.height));
        // Blue, green, red and an unused byte: what every screen of 24 or 32 bits has.
        let rgb = image.data.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect::<Vec<_>>();
        (rgb.len() == width * height * 3).then_some(soundcraft_dsp::WindowPicture { width, height, rgb })
    }

    pub fn is_open(&self) -> bool {
        let Some(x) = x().filter(|_| on_main_thread()) else { return false };
        x.pump();
        self.shown.load(Ordering::Relaxed) && !x.closed().contains(&self.id)
    }

    pub fn close(self) {
        let Some(x) = x().filter(|_| on_main_thread()) else { return };
        x.closed().remove(&self.id);
        x.children().retain(|c| c.host != self.id);
        let _ = x.conn.destroy_window(self.id);
        let _ = x.conn.flush();
    }
}

/// Resizes a host window (`window` from [`HostWindow::raw`]); main thread only.
pub fn resize(window: *mut c_void, w: f64, h: f64) {
    let Some(x) = x().filter(|_| on_main_thread()) else { return };
    let Ok(id) = Window::try_from(window as usize) else { return };
    if id == 0 {
        return;
    }
    let (width, height) = dims(w, h);
    x.size_hints(id, width.into(), height.into());
    let _ = x.conn.configure_window(id, &ConfigureWindowAux::new().width(u32::from(width)).height(u32::from(height)));
    let _ = x.conn.flush();
}
