use super::{
    AtomicBool, AtomicU8, AtomicU64, AtomicUsize, CLAP_EXT_GUI, CLAP_EXT_LATENCY, CLAP_EXT_LOG, CLAP_EXT_PARAMS, CLAP_EXT_STATE, CLAP_EXT_TRACK_INFO,
    CLAP_EXT_TRACK_INFO_COMPAT, CLAP_LOG_ERROR, CLAP_LOG_FATAL, CLAP_LOG_WARNING, CLAP_TRACK_INFO_HAS_TRACK_NAME, CStr, EDIT_CAP, Mutex, Ordering,
    PoisonError, c_char, c_void, clap_host, clap_host_gui, clap_host_latency, clap_host_log, clap_host_params, clap_host_state, clap_host_track_info,
    clap_id, clap_log_severity, clap_param_clear_flags, clap_param_rescan_flags, clap_track_info, read_cstr, write_name,
};
#[cfg(all(unix, not(target_os = "macos")))]
use super::{CLAP_EXT_POSIX_FD_SUPPORT, CLAP_EXT_TIMER_SUPPORT, clap_host_posix_fd_support, clap_host_timer_support};

// ---- host side -----------------------------------------------------------------------------

/// `gui_closed`: the floating window was closed.
pub(super) const GUI_CLOSED: u8 = 1;
/// `gui_closed`: the plugin lost its GUI, which is still to be destroyed.
pub(super) const GUI_DESTROYED: u8 = 2;

/// Flags the plugin raises through the host callbacks (any thread).
pub(crate) struct HostState {
    pub restart: AtomicBool,
    /// `clap_host.request_process`. Recorded but never read: we process every block while the
    /// transport runs and do not wake a stopped plugin (open question).
    pub process: AtomicBool,
    /// `clap_host_params.request_flush`: `process` answers it for a plugin that is processed; for
    /// one that is not, the audio thread calls `clap_plugin_params.flush`, at most once per
    /// callback (`Plugin::flush`).
    pub flush: AtomicBool,
    pub callback: AtomicBool,
    pub latency_changed: AtomicBool,
    /// A rescan was requested since the editor last took the edits ([`HostState::take_edits`]).
    pub params_rescan: AtomicBool,
    /// Whether the plugin is active, and whose turn it is to say so.
    pub activation: super::activation::Activation,
    /// `clap_host_state.mark_dirty`.
    pub dirty: AtomicBool,
    /// `clap_host_gui` requests, serviced by the editor's `idle` on the main thread.
    /// 0, `GUI_CLOSED` or `GUI_DESTROYED`: one value, so a notice from another thread is never seen half done.
    pub gui_closed: AtomicU8,
    pub gui_show: AtomicBool,
    pub gui_hide: AtomicBool,
    /// A size an embedded editor asked for (`width << 32 | height`; 0 = none pending).
    pub gui_resize: AtomicU64,
    /// Parameter changes the plugin reported (output events: typically edits in its GUI),
    /// waiting for the UI. Bounded by `EDIT_CAP`; the audio thread only `try_lock`s it.
    pub edits: Mutex<Vec<(u32, f64)>>,
    /// How many of `edits` were queued before the latest rescan (see [`HostState::note_rescan`]).
    rescan_edits: AtomicUsize,
    /// How many blocks the plugin has processed.
    pub blocks: AtomicU64,
    /// The name of the track the plugin sits on, for `clap.track-info` (`None` until it is known).
    pub track_name: Mutex<Option<String>>,
    /// The timers and descriptors the plugin registered (`clap.timer-support`,
    /// `clap.posix-fd-support`), serviced by the editor's `idle` on the main thread.
    #[cfg(all(unix, not(target_os = "macos")))]
    pub run_loop: super::run_loop::RunLoop,
}

impl Default for HostState {
    /// All flags cleared, and an empty edit queue allocated up front with room for `EDIT_CAP` edits, so
    /// pushing from the audio thread never grows it.
    fn default() -> Self {
        HostState {
            restart: AtomicBool::new(false),
            process: AtomicBool::new(false),
            flush: AtomicBool::new(false),
            callback: AtomicBool::new(false),
            latency_changed: AtomicBool::new(false),
            params_rescan: AtomicBool::new(false),
            activation: super::activation::Activation::default(),
            dirty: AtomicBool::new(false),
            gui_closed: AtomicU8::new(0),
            gui_show: AtomicBool::new(false),
            gui_hide: AtomicBool::new(false),
            gui_resize: AtomicU64::new(0),
            edits: Mutex::new(Vec::with_capacity(EDIT_CAP)),
            rescan_edits: AtomicUsize::new(0),
            blocks: AtomicU64::new(0),
            track_name: Mutex::new(None),
            #[cfg(all(unix, not(target_os = "macos")))]
            run_loop: super::run_loop::RunLoop::default(),
        }
    }
}

impl HostState {
    /// The plugin asked for a rescan (`clap_host_params.rescan`, main thread): the values read
    /// after it are newer than the edits already queued, which are counted.
    pub(crate) fn note_rescan(&self) {
        let queued = self.edits.lock().unwrap_or_else(PoisonError::into_inner).len();
        self.rescan_edits.store(queued, Ordering::Relaxed);
        self.params_rescan.store(true, Ordering::Relaxed);
    }

    /// Drain the queued edits, with how many of them came before the latest rescan when one was
    /// requested since the last call (`None` otherwise).
    pub(crate) fn take_edits(&self) -> (Vec<(u32, f64)>, Option<usize>) {
        let mut e = self.edits.lock().unwrap_or_else(PoisonError::into_inner);
        let before = self.rescan_edits.swap(0, Ordering::Relaxed);
        let rescan = self.params_rescan.swap(false, Ordering::Relaxed).then_some(before);
        let out = e.clone();
        e.clear();
        (out, rescan)
    }
}

/// `width << 32 | height`, as `gui_resize` holds a size.
fn packed(width: u32, height: u32) -> u64 {
    (u64::from(width) << 32) | u64::from(height)
}

impl HostState {
    /// As if no block had run yet, and nothing had been reported in it.
    pub fn forget_start(&self) {
        self.edits.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        self.blocks.store(0, Ordering::Release);
    }

    /// An embedded editor's `request_resize` to `width`×`height`, for the next `idle`.
    pub(super) fn request_resize(&self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.gui_resize.store(packed(width, height), Ordering::Relaxed);
        }
    }

    /// Tells the plugin the size `width`×`height`, through `set_size` (returning its answer). A
    /// request for that same size made during the call is the plugin echoing the size back (a
    /// plugin answering `set_size` with `request_resize`): it is dropped, whatever the answer, or
    /// every `idle` would apply it and ask again. A request for that size already waiting before
    /// the call is the plugin's own: it is dropped only when the plugin took the size (the request
    /// is met); when it declined (a plugin that thinks it is already that size), the next `idle`
    /// still applies it, but only for a `user` resize. When `idle` itself applies a request
    /// (`user` false), the host has just resized the window to that size, so a matching request
    /// that arrived in between is met whatever the plugin answers, and is dropped too. A request
    /// for another size, or one made after the call (a retry), stays.
    pub(super) fn tell_size(&self, width: u32, height: u32, user: bool, set_size: impl FnOnce() -> bool) -> bool {
        let size = packed(width, height);
        let waiting = user && self.gui_resize.load(Ordering::Relaxed) == size;
        let answer = set_size();
        if answer || !waiting {
            let _ = self.gui_resize.compare_exchange(size, 0, Ordering::Relaxed, Ordering::Relaxed);
        }
        answer
    }

    /// Fills in `clap.track-info` with the track's name; false while it is not known.
    pub(super) fn track_info(&self, info: &mut clap_track_info) -> bool {
        let name = self.track_name.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(name) = name.as_deref() else { return false };
        info.flags = CLAP_TRACK_INFO_HAS_TRACK_NAME;
        write_name(name, &mut info.name);
        info.audio_channel_count = 0;
        info.audio_port_type = std::ptr::null();
        true
    }
}

/// SAFETY contract: `host` is null or one of our `clap_host` structs, whose `host_data` points
/// to the `HostState` owned by the same `Instance`.
unsafe fn state<'a>(host: *const clap_host) -> Option<&'a HostState> {
    if host.is_null() {
        return None;
    }
    // SAFETY: non-null host created by `Bundle::instantiate` (contract above).
    let data = unsafe { (*host).host_data } as *const HostState;
    // SAFETY: `host_data` points to the boxed `HostState`, alive as long as the instance.
    unsafe { data.as_ref() }
}

pub(super) unsafe extern "C" fn host_request_restart(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.restart.store(true, Ordering::Relaxed);
    }
}

pub(super) unsafe extern "C" fn host_request_process(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.process.store(true, Ordering::Relaxed);
    }
}

pub(super) unsafe extern "C" fn host_request_callback(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.callback.store(true, Ordering::Relaxed);
    }
}

unsafe extern "C" fn host_log(_host: *const clap_host, severity: clap_log_severity, msg: *const c_char) {
    // SAFETY: CLAP passes a NUL-terminated message (or null, handled).
    let m = unsafe { read_cstr(msg) }.unwrap_or_default();
    match severity {
        CLAP_LOG_ERROR | CLAP_LOG_FATAL => log::error!("clap plugin: {m}"),
        CLAP_LOG_WARNING => log::warn!("clap plugin: {m}"),
        _ => log::debug!("clap plugin: {m}"),
    }
}

unsafe extern "C" fn host_params_rescan(host: *const clap_host, _flags: clap_param_rescan_flags) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.note_rescan();
    }
}

unsafe extern "C" fn host_params_clear(_host: *const clap_host, _id: clap_id, _flags: clap_param_clear_flags) {}

/// `clap_host_params.request_flush`: raises `HostState::flush` for the audio thread to answer.
unsafe extern "C" fn host_params_request_flush(host: *const clap_host) {
    // Only raises a flag (lock-free, no allocation, never calls into the plugin), so it is safe
    // from any thread, including from inside `process` or `params.flush`.
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        // Release: the audio thread that takes the flag also sees the edit written before it.
        s.flush.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn host_latency_changed(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.latency_changed.store(true, Ordering::Relaxed);
    }
}

unsafe extern "C" fn host_state_mark_dirty(host: *const clap_host) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.dirty.store(true, Ordering::Relaxed);
    }
}

unsafe extern "C" fn host_gui_resize_hints_changed(_host: *const clap_host) {}

unsafe extern "C" fn host_gui_request_resize(host: *const clap_host, width: u32, height: u32) -> bool {
    // Floating windows belong to the plugin, which resizes them itself; an embedded editor's host
    // window is resized by the editor's `idle` on the main thread.
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        s.request_resize(width, height);
    }
    true
}

unsafe extern "C" fn host_gui_request_show(host: *const clap_host) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    match unsafe { state(host) } {
        Some(s) => {
            s.gui_show.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

unsafe extern "C" fn host_gui_request_hide(host: *const clap_host) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    match unsafe { state(host) } {
        Some(s) => {
            s.gui_hide.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

unsafe extern "C" fn host_gui_closed(host: *const clap_host, was_destroyed: bool) {
    // SAFETY: the plugin passes back the host pointer we gave it.
    if let Some(s) = unsafe { state(host) } {
        // The higher of the two stays: a later plain close doesn't undo a lost GUI.
        s.gui_closed.fetch_max(if was_destroyed { GUI_DESTROYED } else { GUI_CLOSED }, Ordering::Relaxed);
    }
}

unsafe extern "C" fn host_track_info_get(host: *const clap_host, info: *mut clap_track_info) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it, and its own writable struct (or
    // null, handled).
    match (unsafe { state(host) }, unsafe { info.as_mut() }) {
        (Some(s), Some(info)) => s.track_info(info),
        _ => false,
    }
}

static HOST_STATE: clap_host_state = clap_host_state { mark_dirty: Some(host_state_mark_dirty) };

static HOST_TRACK_INFO: clap_host_track_info = clap_host_track_info { get: Some(host_track_info_get) };

static HOST_GUI: clap_host_gui = clap_host_gui {
    resize_hints_changed: Some(host_gui_resize_hints_changed),
    request_resize: Some(host_gui_request_resize),
    request_show: Some(host_gui_request_show),
    request_hide: Some(host_gui_request_hide),
    closed: Some(host_gui_closed),
};

static HOST_LOG: clap_host_log = clap_host_log { log: Some(host_log) };

static HOST_PARAMS: clap_host_params =
    clap_host_params { rescan: Some(host_params_rescan), clear: Some(host_params_clear), request_flush: Some(host_params_request_flush) };

static HOST_LATENCY: clap_host_latency = clap_host_latency { changed: Some(host_latency_changed) };

pub(super) unsafe extern "C" fn host_get_extension(_host: *const clap_host, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return std::ptr::null();
    }
    // SAFETY: extension ids are NUL-terminated strings (CLAP contract); non-null checked above.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_LOG {
        (&HOST_LOG as *const clap_host_log).cast()
    } else if id == CLAP_EXT_PARAMS {
        (&HOST_PARAMS as *const clap_host_params).cast()
    } else if id == CLAP_EXT_LATENCY {
        (&HOST_LATENCY as *const clap_host_latency).cast()
    } else if id == CLAP_EXT_STATE {
        (&HOST_STATE as *const clap_host_state).cast()
    } else if id == CLAP_EXT_GUI {
        (&HOST_GUI as *const clap_host_gui).cast()
    } else if id == CLAP_EXT_TRACK_INFO || id == CLAP_EXT_TRACK_INFO_COMPAT {
        (&HOST_TRACK_INFO as *const clap_host_track_info).cast()
    } else if let Some(ext) = run_loop_extension(id) {
        ext
    } else {
        // Everything else (thread-check, …) is unsupported: CLAP allows null.
        std::ptr::null()
    }
}

/// `clap.timer-support` and `clap.posix-fd-support`: X11 editors have no event loop of their own
/// and rely on the host's to read their display connection and to repaint.
#[cfg(all(unix, not(target_os = "macos")))]
fn run_loop_extension(id: &CStr) -> Option<*const c_void> {
    if id == CLAP_EXT_TIMER_SUPPORT {
        Some((&HOST_TIMER as *const clap_host_timer_support).cast())
    } else if id == CLAP_EXT_POSIX_FD_SUPPORT {
        Some((&HOST_FD as *const clap_host_posix_fd_support).cast())
    } else {
        None
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn run_loop_extension(_id: &CStr) -> Option<*const c_void> {
    None
}

#[cfg(all(unix, not(target_os = "macos")))]
static HOST_TIMER: clap_host_timer_support =
    clap_host_timer_support { register_timer: Some(host_register_timer), unregister_timer: Some(host_unregister_timer) };
#[cfg(all(unix, not(target_os = "macos")))]
static HOST_FD: clap_host_posix_fd_support =
    clap_host_posix_fd_support { register_fd: Some(host_register_fd), modify_fd: Some(host_modify_fd), unregister_fd: Some(host_unregister_fd) };

#[cfg(all(unix, not(target_os = "macos")))]
unsafe extern "C" fn host_register_timer(host: *const clap_host, period_ms: u32, timer_id: *mut clap_id) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    let Some(s) = (unsafe { state(host) }) else { return false };
    // SAFETY: an out-pointer from the plugin (or null, handled).
    let Some(out) = (unsafe { timer_id.as_mut() }) else { return false };
    match s.run_loop.add_timer(period_ms) {
        Some(id) => {
            *out = id;
            true
        }
        None => false,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
unsafe extern "C" fn host_unregister_timer(host: *const clap_host, timer_id: clap_id) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    unsafe { state(host) }.is_some_and(|s| s.run_loop.remove_timer(timer_id))
}

#[cfg(all(unix, not(target_os = "macos")))]
unsafe extern "C" fn host_register_fd(host: *const clap_host, fd: i32, flags: u32) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    unsafe { state(host) }.is_some_and(|s| s.run_loop.add_fd(fd, flags))
}

#[cfg(all(unix, not(target_os = "macos")))]
unsafe extern "C" fn host_modify_fd(host: *const clap_host, fd: i32, flags: u32) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    unsafe { state(host) }.is_some_and(|s| s.run_loop.modify_fd(fd, flags))
}

#[cfg(all(unix, not(target_os = "macos")))]
unsafe extern "C" fn host_unregister_fd(host: *const clap_host, fd: i32) -> bool {
    // SAFETY: the plugin passes back the host pointer we gave it.
    unsafe { state(host) }.is_some_and(|s| s.run_loop.remove_fd(fd))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The edits queued before the latest rescan are counted apart from those after it, so the
    /// values the rescan read are not overwritten by older edits (#1652 review).
    #[test]
    fn edits_queued_before_a_rescan_are_counted_apart() {
        let s = HostState::default();
        s.edits.lock().unwrap().push((1, 0.2));
        s.note_rescan();
        s.edits.lock().unwrap().push((2, 0.7));
        assert_eq!(s.take_edits(), (vec![(1, 0.2), (2, 0.7)], Some(1)));
        assert_eq!(s.take_edits(), (vec![], None), "drained, rescan taken");
        s.edits.lock().unwrap().push((1, 0.3));
        s.note_rescan();
        s.note_rescan();
        s.edits.lock().unwrap().push((1, 0.4));
        assert_eq!(s.take_edits(), (vec![(1, 0.3), (1, 0.4)], Some(1)), "the latest rescan counts");
    }

    /// A plugin answering `set_size` by requesting the same size again has that echo dropped,
    /// whether it accepted the size or declined it as already applied; so the next `idle` neither
    /// resizes nor asks again.
    #[test]
    fn a_size_echoed_from_set_size_is_dropped() {
        let host = HostState::default();
        for answer in [true, false] {
            let told = host.tell_size(800, 600, true, || {
                host.request_resize(800, 600);
                answer
            });
            assert_eq!(told, answer);
            assert_eq!(host.gui_resize.load(Ordering::Relaxed), 0, "echo with answer {answer}");
        }
    }

    /// A request made after `set_size` returned (a retry of a size the plugin refused) or for
    /// another size during the call is kept for the next `idle`.
    #[test]
    fn a_retry_or_another_size_is_kept() {
        let host = HostState::default();
        assert!(!host.tell_size(800, 600, true, || false));
        host.request_resize(800, 600);
        assert_eq!(host.gui_resize.load(Ordering::Relaxed), packed(800, 600), "a retry after the call");
        host.gui_resize.store(0, Ordering::Relaxed);
        host.tell_size(800, 600, true, || {
            host.request_resize(900, 700);
            true
        });
        assert_eq!(host.gui_resize.load(Ordering::Relaxed), packed(900, 700), "another size during the call");
    }

    /// When `idle` applies a request, a matching one that arrived after `idle` took the slot is
    /// met by that same resize: it is dropped even if the plugin declines, so the next `idle` does
    /// not resize again. A user resize keeps it on a decline.
    #[test]
    fn an_idle_resize_drops_a_matching_request_even_when_declined() {
        let host = HostState::default();
        host.request_resize(800, 600);
        assert!(!host.tell_size(800, 600, false, || false));
        assert_eq!(host.gui_resize.load(Ordering::Relaxed), 0, "idle: met by the resize just applied");
        host.request_resize(800, 600);
        assert!(!host.tell_size(800, 600, true, || false));
        assert_eq!(host.gui_resize.load(Ordering::Relaxed), packed(800, 600), "user: kept for the next idle");
    }

    /// `clap.track-info` answers only once the track's name is known, and gives it NUL-terminated,
    /// cut to fit the plugin's buffer on a character boundary.
    #[test]
    fn track_info_gives_the_name_once_known_cut_to_fit() {
        use super::super::read_name;
        use clap_sys::string_sizes::CLAP_NAME_SIZE;
        let host = HostState::default();
        let mut info = clap_track_info {
            flags: 0,
            // Not zeroed: the answer must end the name itself.
            name: [b'x' as c_char; CLAP_NAME_SIZE],
            color: clap_sys::color::clap_color { alpha: 0, red: 0, green: 0, blue: 0 },
            audio_channel_count: 0,
            audio_port_type: std::ptr::null(),
        };
        assert!(!host.track_info(&mut info), "no name yet");
        *host.track_name.lock().unwrap() = Some("Kick".into());
        assert!(host.track_info(&mut info));
        assert_ne!(info.flags & CLAP_TRACK_INFO_HAS_TRACK_NAME, 0);
        assert_eq!(read_name(&info.name), "Kick");
        // Two-byte characters: one straddles the last byte the buffer has room for.
        let long = "é".repeat(CLAP_NAME_SIZE);
        *host.track_name.lock().unwrap() = Some(long.clone());
        assert!(host.track_info(&mut info));
        let got = read_name(&info.name);
        assert!(got.len() < CLAP_NAME_SIZE && long.starts_with(&got) && got.len() > CLAP_NAME_SIZE - 4, "{got:?}");
    }
}
