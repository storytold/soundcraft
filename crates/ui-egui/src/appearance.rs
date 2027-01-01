//! The desktop's dark/light setting for the System theme on Linux, where eframe/winit reports no
//! system theme to egui.
//!
//! The XDG settings portal (`org.freedesktop.appearance` / `color-scheme`) is read once on a worker
//! thread, which then follows its `SettingChanged` signal and wakes the UI only when the value
//! changes. Nothing is polled. Elsewhere egui's own report (`Context::system_theme`) is enough.

/// egui's own report when it has one, otherwise the desktop's.
pub fn resolve(reported: Option<egui::Theme>, desktop: impl FnOnce() -> Option<egui::Theme>) -> Option<egui::Theme> {
    reported.or_else(desktop)
}

/// The desktop's appearance, or `None` when it is unknown or this platform has no portal.
/// Unit tests never ask the real desktop, so they do not depend on the machine's setting: they
/// read [`tests::set_desktop`]'s stand-in, if any.
pub fn desktop_theme(ctx: &egui::Context) -> Option<egui::Theme> {
    #[cfg(all(target_os = "linux", not(test)))]
    {
        linux::current(ctx)
    }
    #[cfg(all(not(target_os = "linux"), not(test)))]
    {
        let _ = ctx;
        None
    }
    #[cfg(test)]
    {
        let _ = ctx;
        tests::DESKTOP.with_borrow_mut(|d| d.as_mut().and_then(|d| d()))
    }
}

#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod linux {
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::{Arc, OnceLock};

    const PORTAL_NAMESPACE: &str = "org.freedesktop.appearance";
    const PORTAL_KEY: &str = "color-scheme";

    /// The last `color-scheme` seen: 0 = unknown or no preference, 1 = dark, 2 = light.
    static STATE: OnceLock<Arc<AtomicU8>> = OnceLock::new();

    pub fn current(ctx: &egui::Context) -> Option<egui::Theme> {
        let state = STATE.get_or_init(|| {
            let value = Arc::new(AtomicU8::new(0));
            let (worker_value, worker_ctx) = (Arc::clone(&value), ctx.clone());
            // If the thread cannot start, the value stays 0 and System keeps following egui only.
            let _ = std::thread::Builder::new().name("appearance-portal".into()).spawn(move || watch(&worker_value, &worker_ctx));
            value
        });
        decode(u32::from(state.load(Ordering::Relaxed)))
    }

    async fn portal_proxy() -> Option<zbus::Proxy<'static>> {
        let conn = zbus::connection::Builder::session().method_timeout(std::time::Duration::from_secs(2)).build().await.ok()?;
        zbus::Proxy::new(&conn, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings").await.ok()
    }

    fn watch(value: &AtomicU8, ctx: &egui::Context) {
        zbus::block_on(watch_portal(value, ctx));
    }

    async fn watch_portal(value: &AtomicU8, ctx: &egui::Context) {
        use zbus::export::futures_core::Stream;
        let Some(proxy) = portal_proxy().await else { return };
        // Subscribe before Read so a change during startup is queued rather than lost.
        let Ok(mut signals) = proxy.receive_signal("SettingChanged").await else { return };
        let initial: Option<zbus::OwnedVariant> = proxy.call("Read", &(PORTAL_NAMESPACE, PORTAL_KEY)).await.ok();
        publish(value, ctx, initial.and_then(portal_code).and_then(decode));
        // Waits until the portal sends a signal: no polling.
        while let Some(message) = std::future::poll_fn(|cx| std::pin::Pin::new(&mut signals).poll_next(cx)).await {
            let Ok((namespace, key, changed)) = message.body().deserialize::<(String, String, zbus::OwnedVariant)>() else {
                continue;
            };
            if namespace == PORTAL_NAMESPACE && key == PORTAL_KEY {
                publish(value, ctx, portal_code(changed).and_then(decode));
            }
        }
    }

    fn publish(value: &AtomicU8, ctx: &egui::Context, theme: Option<egui::Theme>) {
        if value.swap(code_of(theme), Ordering::Relaxed) != code_of(theme) {
            ctx.request_repaint();
        }
    }

    /// The `u32` inside a portal value. `Settings.Read` answers a variant, and some portals nest
    /// another variant inside it.
    fn portal_code(value: zbus::OwnedVariant) -> Option<u32> {
        let mut value: zbus::Variant<'_> = value.into();
        for _ in 0..4 {
            match value {
                zbus::Variant::Variant(inner) => value = *inner,
                other => return u32::try_from(other).ok(),
            }
        }
        None
    }

    /// The portal's `color-scheme`: 0 = no preference, 1 = prefer dark, 2 = prefer light.
    pub(super) fn decode(code: u32) -> Option<egui::Theme> {
        match code {
            1 => Some(egui::Theme::Dark),
            2 => Some(egui::Theme::Light),
            _ => None,
        }
    }

    fn code_of(theme: Option<egui::Theme>) -> u8 {
        match theme {
            Some(egui::Theme::Dark) => 1,
            Some(egui::Theme::Light) => 2,
            None => 0,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    type Desktop = Box<dyn FnMut() -> Option<egui::Theme>>;

    thread_local! {
        pub(super) static DESKTOP: RefCell<Option<Desktop>> = const { RefCell::new(None) };
    }

    /// Stands in for the desktop's setting on this thread: each read calls `desktop`.
    pub(crate) fn set_desktop(desktop: Option<Desktop>) {
        DESKTOP.with_borrow_mut(|d| *d = desktop);
    }

    #[test]
    fn desktop_setting_is_used_only_when_egui_reports_nothing() {
        assert_eq!(resolve(None, || Some(egui::Theme::Light)), Some(egui::Theme::Light));
        assert_eq!(resolve(None, || None), None);
        assert_eq!(resolve(Some(egui::Theme::Dark), || Some(egui::Theme::Light)), Some(egui::Theme::Dark));
        let asked = std::cell::Cell::new(false);
        let theme = resolve(Some(egui::Theme::Light), || {
            asked.set(true);
            None
        });
        assert_eq!(theme, Some(egui::Theme::Light));
        assert!(!asked.get(), "must not ask the desktop");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn portal_color_scheme_codes() {
        assert_eq!(linux::decode(1), Some(egui::Theme::Dark));
        assert_eq!(linux::decode(2), Some(egui::Theme::Light));
        assert_eq!(linux::decode(0), None);
        assert_eq!(linux::decode(7), None);
    }
}
