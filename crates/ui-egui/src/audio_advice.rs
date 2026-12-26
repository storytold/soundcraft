//! What the app does for a short latency with any audio interface: it looks for the shortest buffer the computer keeps up
//! with, and says when an interface's ASIO driver is installed but Windows' own is used.

use crate::SoundApp;
use crate::localization::text;
use soundcraft_playback::{AudioConfig, asio_drivers, devices::STANDARD_BUFFERS};
use soundcraft_time::Range;

/// The share of each buffer kept busy besides the session: what is left for more tracks and plugins.
const TO_SPARE: f32 = 0.4;
/// A device just opened is left alone this long, then listened to that long, in seconds.
const SETTLES: f64 = 1.0;
const TRIED_FOR: f64 = 8.0;
/// How long a device may take to open.
const OPENS: f64 = 10.0;

#[derive(Default)]
pub struct AudioAdvice {
    search: Option<Search>,
    /// What came of the last search.
    pub(crate) found: Option<String>,
    /// Installed ASIO drivers; read once, on the first frame.
    pub drivers: Option<Vec<String>>,
    /// Whether this build opens ASIO drivers.
    pub no_asio: bool,
    /// Said on the status line.
    told: bool,
    /// The driver being changed to, and what to go back to if it doesn't open.
    turning: Option<(AudioConfig, AudioConfig)>,
}

struct Search {
    before: AudioConfig,
    /// Shortest first.
    sizes: Vec<u32>,
    next: usize,
    /// When it began with this size, by the app's clock, and when it began to listen.
    since: f64,
    listening: Option<f64>,
    /// How many the device opened with.
    opened: usize,
}

/// The sizes to try, shortest first, on a device whose driver allows `range`. None when it runs at one only.
fn sizes(range: Option<(u32, u32)>) -> Vec<u32> {
    let (min, max) = range.unwrap_or((64, 2048));
    if min == max {
        return Vec::new();
    }
    let mut sizes: Vec<u32> = STANDARD_BUFFERS.into_iter().filter(|n| (64..=2048).contains(n) && (min..=max).contains(n)).collect();
    if sizes.is_empty() {
        sizes = vec![min, max];
    }
    sizes
}

/// Whether `cfg` opens Windows' own driver rather than an interface's.
fn is_ordinary(cfg: &AudioConfig) -> bool {
    cfg.system.as_deref().is_none_or(|s| s.eq_ignore_ascii_case("WASAPI"))
}

impl SoundApp {
    /// Follows what runs, once a frame.
    pub(crate) fn follow_audio_advice(&mut self, ctx: &egui::Context) {
        if self.audio_advice.drivers.is_none() {
            self.audio_advice.drivers = Some(asio_drivers::installed());
            self.audio_advice.no_asio = !asio_drivers::BUILT;
        }
        self.follow_turn_to_asio(ctx);
        self.follow_buffer_search(ctx);
        // After what else is said of the device while it opens.
        let open = self.player.as_ref().is_some_and(|p| !p.output_pending());
        if open && !self.audio_advice.told && self.ui.status.is_empty() && self.audio_advice.search.is_none() && !self.unused_asio().is_empty() {
            self.audio_advice.told = true;
            self.ui
                .say(text("Your audio interface's ASIO driver is installed but not used: see Setup › Playback Engine for a shorter latency.").into());
        }
    }

    /// The installed ASIO drivers while Windows' own driver is used.
    pub(crate) fn unused_asio(&self) -> Vec<String> {
        if self.ui.asio_hint_off || !is_ordinary(&self.ui.audio) {
            return Vec::new();
        }
        self.audio_advice.drivers.clone().unwrap_or_default()
    }

    /// Opens the interface through its ASIO driver; back to what is open now if that fails.
    pub(crate) fn turn_to_asio(&mut self, driver: &str) {
        let before = self.ui.audio.clone();
        let name = Some(driver.to_owned());
        // Rate and buffer as the driver has them: they were chosen for another.
        let to = AudioConfig { system: Some("ASIO".into()), output: name.clone(), input: name, sample_rate: None, buffer_size: None };
        match self.apply_audio_config(to.clone()) {
            Ok(()) => self.audio_advice.turning = Some((to, before)),
            Err(e) => self.ui.say(e),
        }
    }

    fn follow_turn_to_asio(&mut self, ctx: &egui::Context) {
        let Some((to, before)) = self.audio_advice.turning.take() else { return };
        // Something else was chosen since.
        if self.ui.audio != to {
            return;
        }
        let Some(p) = &self.player else { return };
        if p.output_pending() {
            ctx.request_repaint_after_secs(0.1);
            self.audio_advice.turning = Some((to, before));
            return;
        }
        let name = to.output.clone().unwrap_or_default();
        if !p.silent && !p.lost() && p.device_name == name {
            self.ui.say(crate::localized_format!("“{name}” is open with its ASIO driver.", name = name));
            return;
        }
        let _ = self.apply_audio_config(before);
        self.ui.say(crate::localized_format!(
            "“{name}” did not open with its ASIO driver. Check that it is connected and that no other program uses it. The former driver is back.",
            name = name
        ));
    }

    /// Looks for the shortest buffer without dropouts. An error says why it can't.
    pub(crate) fn begin_buffer_search(&mut self) -> Result<(), String> {
        let t = &self.engine.transport;
        if t.recording || self.take_tail.is_some() {
            return Err(text("stop recording before changing the audio device").into());
        }
        if self.relay.bounce.is_some() || self.audio_advice.search.is_some() {
            return Err(text("The audio device is busy: try again in a moment").into());
        }
        let Some(p) = self.player.as_ref().filter(|p| !p.silent && !p.lost() && !p.output_pending()) else {
            return Err(text("No audio device is open").into());
        };
        let sizes = sizes(p.device_buffer_range);
        if sizes.is_empty() {
            self.audio_advice.found = Some(fixed_buffer(p.device_buffer_running.or(p.device_buffer)));
            return Ok(());
        }
        if self.is_playing() {
            self.stop_play_unasked();
        }
        self.audio_advice.found = None;
        self.audio_advice.search = Some(Search { before: self.ui.audio.clone(), sizes, next: 0, since: self.uptime, listening: None, opened: 0 });
        self.try_next_buffer();
        Ok(())
    }

    /// How far the search got: the size being tried, and 0 to 1 for it.
    pub(crate) fn buffer_search(&self) -> Option<(u32, f32)> {
        let s = self.audio_advice.search.as_ref()?;
        let done = s.listening.map_or(0.0, |from| ((self.uptime - from) / TRIED_FOR) as f32);
        Some((s.sizes.get(s.next).copied()?, done.clamp(0.0, 1.0)))
    }

    pub(crate) fn cancel_buffer_search(&mut self) {
        let Some(search) = self.audio_advice.search.take() else { return };
        self.end_trial();
        let _ = self.apply_audio_config(search.before);
        self.audio_advice.found = Some(text("Cancelled: the buffer is as it was.").into());
    }

    /// The session is heard again, and stands where it stood.
    fn end_trial(&mut self) {
        let at = self.position();
        if let Some(p) = &self.player {
            p.stop();
            p.try_buffer(0.0);
            p.locate(at);
        }
    }

    /// Opens the device with the size that is next, or ends the search when there is none.
    fn try_next_buffer(&mut self) {
        self.end_trial();
        let Some(s) = &mut self.audio_advice.search else { return };
        s.since = self.uptime;
        s.listening = None;
        if let Some(size) = s.sizes.get(s.next).copied() {
            let cfg = AudioConfig { buffer_size: Some(size), ..s.before.clone() };
            let _ = self.apply_audio_config(cfg);
            return;
        }
        let Some(s) = self.audio_advice.search.take() else { return };
        let _ = self.apply_audio_config(s.before);
        let running = self.player.as_ref().and_then(|p| p.device_buffer_running.or(p.device_buffer));
        self.audio_advice.found = Some(if s.opened == 0 {
            fixed_buffer(running)
        } else {
            text("Every buffer size dropped out, so nothing was changed. Close other programs, or choose the largest size.").into()
        });
    }

    fn follow_buffer_search(&mut self, ctx: &egui::Context) {
        let Some(s) = &self.audio_advice.search else { return };
        ctx.request_repaint_after_secs(0.05);
        let (since, listening, now) = (s.since, s.listening, self.uptime);
        let Some(size) = s.sizes.get(s.next).copied() else { return };
        // Something else was started or chosen meanwhile.
        if self.engine.transport.playing || self.ui.audio != (AudioConfig { buffer_size: Some(size), ..s.before.clone() }) {
            if self.engine.transport.playing {
                self.stop_play_unasked();
                self.cancel_buffer_search();
            } else {
                self.audio_advice.search = None;
                self.end_trial();
            }
            return;
        }
        let Some(p) = &self.player else { return };
        if p.output_pending() && now - since < OPENS {
            return;
        }
        // A size that the driver refuses opens at another.
        let usable = !p.output_pending() && !p.silent && !p.lost() && p.device_buffer == Some(size);
        let Some(from) = listening else {
            if usable && now - since < SETTLES {
                return;
            }
            if usable {
                p.try_buffer(TO_SPARE);
                self.play_for_trial();
            }
            let Some(s) = &mut self.audio_advice.search else { return };
            if usable {
                s.listening = Some(now);
                s.opened += 1;
            } else {
                s.next += 1;
                self.try_next_buffer();
            }
            return;
        };
        if !usable || p.dropouts_in_trial() > 0 {
            if let Some(s) = &mut self.audio_advice.search {
                s.next += 1;
            }
            self.try_next_buffer();
        } else if now - from >= TRIED_FOR {
            let heard = p.audio_load().callbacks > 0;
            if !heard {
                if let Some(s) = &mut self.audio_advice.search {
                    s.next += 1;
                }
                self.try_next_buffer();
                return;
            }
            let said = crate::localized_format!(
                "{size} samples: the shortest buffer without dropouts here, with {spare}% of the computer's time to spare.",
                size = size,
                spare = (TO_SPARE * 100.0) as u32
            );
            self.audio_advice.search = None;
            self.end_trial();
            self.ui.say(said.clone());
            self.audio_advice.found = Some(said);
        }
    }

    /// Plays the session round and round for the trial, unheard. The app's own transport stays stopped, so no automation is
    /// written and the playhead stays.
    fn play_for_trial(&self) {
        let clips = self.engine.session().tracks.iter().filter_map(|t| t.playlist()).flat_map(|l| &l.clips);
        let length = clips.map(|c| c.end()).max().unwrap_or(0);
        if let Some(p) = &self.player
            && length > 0
        {
            let all = Range::new(0, length);
            let at = self.position();
            p.play(if at < length { at } else { 0 }, None, Some(all));
        }
    }
}

fn fixed_buffer(running: Option<u32>) -> String {
    match running {
        Some(n) => crate::localized_format!(
            "The driver only runs at {n} samples here. Change the size in the audio interface's own control panel, then use Reconnect audio device.",
            n = n
        ),
        None => {
            text("The driver chooses the buffer itself. Change the size in the audio interface's own control panel, then use Reconnect audio device.")
                .into()
        }
    }
}

/// The Playback Engine's row for the search. `draft`: the window holds edits not applied yet.
pub(crate) fn buffer_row(app: &mut SoundApp, ui: &mut egui::Ui, draft: bool) {
    if let Some((size, done)) = app.buffer_search() {
        ui.horizontal(|ui| {
            ui.add(egui::ProgressBar::new(done).desired_width(120.0));
            ui.label(crate::localized_format!("Trying {size} samples, without sound...", size = size));
            if ui.button(text("Cancel")).clicked() {
                app.cancel_buffer_search();
            }
        });
        return;
    }
    let hint = text("Tries each buffer size with the session playing unheard, and keeps the shortest without dropouts. It takes up to a minute.");
    if ui.add_enabled(!draft, egui::Button::new(text("Find the best buffer size"))).on_hover_text(hint).clicked()
        && let Err(e) = app.begin_buffer_search()
    {
        app.audio_advice.found = Some(e);
    }
    if let Some(found) = &app.audio_advice.found {
        ui.label(found);
    }
}

/// The Playback Engine's note on an ASIO driver that is installed but not used.
pub(crate) fn asio_note(app: &mut SoundApp, ui: &mut egui::Ui) {
    let drivers = app.unused_asio();
    if drivers.is_empty() {
        return;
    }
    ui.add_space(4.0);
    let warn = ui.visuals().warn_fg_color;
    ui.label(
        egui::RichText::new(text("The audio interface is open with Windows' own driver. Its ASIO driver is installed and has a shorter latency."))
            .color(warn),
    );
    if app.audio_advice.no_asio {
        ui.label(crate::localized_format!(
            "Installed: {names}. This build of Orion-Studio has no ASIO: build it with --features asio.",
            names = drivers.join(", ")
        ));
    }
    ui.horizontal_wrapped(|ui| {
        if !app.audio_advice.no_asio {
            for d in &drivers {
                if ui.button(crate::localized_format!("Use “{name}”", name = d)).clicked() {
                    app.turn_to_asio(d);
                }
            }
        }
        if ui.button(text("Don't tell me again")).clicked() {
            app.ui.asio_hint_off = true;
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::Services;

    #[test]
    fn the_sizes_tried_are_those_the_driver_allows() {
        assert_eq!(sizes(None), [64, 128, 256, 512, 1024, 2048]);
        assert_eq!(sizes(Some((96, 512))), [128, 256, 512]);
        assert_eq!(sizes(Some((144, 240))), [144, 240], "no standard size fits");
        assert!(sizes(Some((256, 256))).is_empty(), "set in the interface's control panel");
    }

    #[test]
    fn an_installed_asio_driver_is_told_of_only_while_windows_own_is_used() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert!(app.unused_asio().is_empty());
        app.audio_advice.drivers = Some(vec!["Onyx".into()]);
        assert_eq!(app.unused_asio(), ["Onyx"]);
        app.ui.audio.system = Some("ASIO".into());
        assert!(app.unused_asio().is_empty());
        app.ui.audio.system = Some("WASAPI".into());
        app.ui.asio_hint_off = true;
        assert!(app.unused_asio().is_empty(), "not again");
    }

    #[test]
    fn a_search_without_a_device_changes_nothing() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let before = app.ui.audio.clone();
        assert!(app.begin_buffer_search().is_err());
        assert_eq!((app.ui.audio.clone(), app.buffer_search()), (before, None));
    }
}
