//! Hearing a note from the MIDI Editor: a piano key or a fret pressed with the pointer sounds on
//! the track's instrument until the button goes up or the pointer leaves it; one played from the
//! keyboard (Enter) or a clicked note sounds for [`TAP_SECS`]. Everything goes through
//! `midi.audition`, as an agent's note would.
//!
//! Every note sounded is released. A pointer-held note has to be claimed again by its widget on
//! every UI pass ([`hold`]); [`settle`], at the end of each pass, releases one nobody claimed, so
//! the note also ends when its widget is no longer drawn: another view, another clip or track, the
//! editor closed. The window losing focus ends whatever sounds. Sounding a note releases the one
//! before, so at most one note is held at a time.

use crate::SoundApp;
use serde_json::json;
use soundcraft_model::TrackId;

/// How long a note played from the keyboard, or by clicking a note in the roll, sounds.
pub(super) const TAP_SECS: f64 = 0.35;

/// The note the editor sounds now.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Held {
    track: TrackId,
    pitch: u8,
    /// When a timed note ends; `None` while a pointer holds it.
    until: Option<f64>,
    /// The pass a pointer last claimed it in.
    claimed: u64,
}

/// What the editor auditions.
#[derive(Debug, Clone, Default)]
pub struct AuditionState {
    held: Option<Held>,
    /// UI passes so far.
    pass: u64,
    /// Why the last note could not sound, as last told: said once until a note sounds again, so
    /// the status line is not repeated on every key.
    told: Option<String>,
}

impl AuditionState {
    /// The pitch sounding on `track`, for the keys and frets to light.
    pub(crate) fn sounding(&self, track: TrackId) -> Option<u8> {
        self.held.filter(|h| h.track == track).map(|h| h.pitch)
    }
}

/// A pointer holds `pitch` on `track` in this pass: it sounds until no pass claims it.
pub(super) fn hold(app: &mut SoundApp, track: TrackId, pitch: u8) {
    let pass = app.midi.audition.pass;
    if let Some(h) = app.midi.audition.held.as_mut().filter(|h| h.track == track && h.pitch == pitch && h.until.is_none()) {
        h.claimed = pass;
        return;
    }
    sound(app, track, pitch, 100, None);
}

/// A pointer clicked `pitch` on `track`. A press held over a pass already sounded it; a press and
/// release in one frame did not, and it sounds for [`TAP_SECS`] now.
pub(super) fn clicked(app: &mut SoundApp, track: TrackId, pitch: u8) {
    if !app.midi.audition.held.is_some_and(|h| h.track == track && h.pitch == pitch && h.until.is_none()) {
        tap(app, track, pitch, 100);
    }
}

/// Sound `pitch` on `track` for [`TAP_SECS`].
pub(super) fn tap(app: &mut SoundApp, track: TrackId, pitch: u8, velocity: u8) {
    let until = app.uptime + TAP_SECS;
    sound(app, track, pitch, velocity, Some(until));
}

fn sound(app: &mut SoundApp, track: TrackId, pitch: u8, velocity: u8, until: Option<f64>) {
    release(app);
    let pass = app.midi.audition.pass;
    match app.run("midi.audition", json!({"track": track.0, "note": pitch, "velocity": velocity.clamp(1, 127), "on": true})) {
        Ok(v) if v["sent"] == true => {
            app.midi.audition.held = Some(Held { track, pitch, until, claimed: pass });
            app.midi.audition.told = None;
        }
        Ok(v) => {
            // Nothing can sound it: say why, once (rule: no silent note passed off as played).
            let why = match v["reason"].as_str() {
                Some("no_instrument") => crate::localization::text("The track has no instrument to play the note"),
                Some("inactive") => crate::localization::text("The track is inactive, so the note is not heard"),
                Some("queue_full") => crate::localization::text("Too many notes at once: the note is not heard"),
                _ => crate::localization::text("No audio output: the note is not heard"),
            }
            .to_string();
            if app.midi.audition.told.as_deref() != Some(why.as_str()) {
                app.ui.status.clone_from(&why);
                app.midi.audition.told = Some(why);
            }
        }
        // The engine refused it; `run` put the reason on the status line.
        Err(_) => {}
    }
    app.forward_auditions();
}

/// Release the note that sounds, if any.
pub(crate) fn release(app: &mut SoundApp) {
    if let Some(h) = app.midi.audition.held.take() {
        let _ = app.run("midi.audition", json!({"track": h.track.0, "note": h.pitch, "on": false}));
        app.forward_auditions();
    }
}

/// A logic tick, also while the window is hidden and no UI pass runs: a timed note whose time is
/// up ends, and so does any note while the window is hidden, as no pass can claim it then.
/// Passes are counted by [`settle`] only.
pub(crate) fn tick(app: &mut SoundApp, hidden: bool) {
    let Some(h) = app.midi.audition.held else { return };
    if hidden || h.until.is_some_and(|t| app.uptime >= t) {
        release(app);
    }
}

/// End of a UI pass: release a pointer-held note no widget claimed in it, a timed note whose time
/// is up, and everything when the window has lost focus.
pub(crate) fn settle(app: &mut SoundApp, ctx: &egui::Context) {
    let pass = app.midi.audition.pass;
    app.midi.audition.pass = pass.wrapping_add(1);
    let Some(h) = app.midi.audition.held else { return };
    let focused = ctx.input(|i| i.focused);
    let over = match h.until {
        None => h.claimed != pass,
        Some(t) => app.uptime >= t,
    };
    if over || !focused {
        release(app);
    } else if let Some(t) = h.until {
        // No input may come to wake the next pass: ask for one when the note is due to end.
        ctx.request_repaint_after_secs((t - app.uptime).max(0.0) as f32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};

    /// An app with no audio device whose engine believes it has one, so notes count as sent, and
    /// two instrument tracks.
    fn app() -> (SoundApp, TrackId, TrackId) {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.engine.live_audio = true;
        let mut track = |name| {
            let t = app.engine.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some(name));
            app.engine.session_mut().track_mut(t).unwrap().instrument = Some(Insert::new("subtractive_synth"));
            t
        };
        let (a, b) = (track("Keys"), track("Pad"));
        (app, a, b)
    }

    /// One UI pass: `widgets` claim what they hold, then the pass settles.
    fn pass(app: &mut SoundApp, ctx: &egui::Context, focused: bool, widgets: impl FnOnce(&mut SoundApp)) {
        ctx.begin_pass(egui::RawInput { focused, ..Default::default() });
        widgets(app);
        settle(app, ctx);
        // No renderer here: drop the font atlas egui hands over.
        ctx.end_pass().textures_delta.clear();
    }

    /// The `midi.audition` calls made so far: track, note and whether it sounds.
    fn calls(app: &SoundApp) -> Vec<(u64, Option<u64>, bool)> {
        let journal = app.engine.journal.iter().filter(|(id, _)| id == "midi.audition");
        journal.map(|(_, p)| (p["track"].as_u64().unwrap_or(0), p["note"].as_u64(), p["on"] == true)).collect()
    }

    #[test]
    fn a_held_key_is_released_once_no_pass_claims_it_and_when_the_window_loses_focus() {
        let (mut app, a, _) = app();
        let ctx = egui::Context::default();
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), Some(60), "held while a widget claims it, sounded once");
        // The button went up, or the pointer left the key: nobody claims it.
        pass(&mut app, &ctx, true, |_| {});
        assert_eq!(app.midi.audition.sounding(a), None);
        assert_eq!(calls(&app), [(a.0, Some(60), true), (a.0, Some(60), false)]);
        // Still held by the pointer, but the window lost focus.
        pass(&mut app, &ctx, true, |app| hold(app, a, 62));
        pass(&mut app, &ctx, false, |app| hold(app, a, 62));
        assert_eq!(app.midi.audition.sounding(a), None);
        assert_eq!(calls(&app).last(), Some(&(a.0, Some(62), false)));
    }

    #[test]
    fn another_track_or_key_releases_the_note_before_it_and_a_tap_ends_on_time() {
        let (mut app, a, b) = app();
        let ctx = egui::Context::default();
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        // The editor now shows a clip on another track (or the pointer slid to another key).
        pass(&mut app, &ctx, true, |app| hold(app, b, 64));
        assert_eq!(calls(&app), [(a.0, Some(60), true), (a.0, Some(60), false), (b.0, Some(64), true)]);
        pass(&mut app, &ctx, true, |_| {});
        // A keyboard tap sounds for a moment, then ends without any input.
        pass(&mut app, &ctx, true, |app| tap(app, a, 67, 90));
        pass(&mut app, &ctx, true, |_| {});
        assert_eq!(app.midi.audition.sounding(a), Some(67), "a tap outlasts the pass it was made in");
        app.uptime += TAP_SECS * 2.0;
        pass(&mut app, &ctx, true, |_| {});
        assert_eq!(app.midi.audition.sounding(a), None);
        let calls = calls(&app);
        let on = calls.iter().filter(|c| c.2).count();
        assert_eq!(on, calls.len() - on, "every note sounded was released: {calls:?}");
    }

    #[test]
    fn a_click_with_no_held_frame_sounds_and_a_held_one_is_not_struck_again() {
        let (mut app, a, _) = app();
        let ctx = egui::Context::default();
        // Press and release in one frame: no pass held the key, the click sounds it.
        pass(&mut app, &ctx, true, |app| clicked(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), Some(60));
        app.uptime += TAP_SECS * 2.0;
        pass(&mut app, &ctx, true, |_| {});
        // A press held over a pass sounded already: its click does not strike it again.
        pass(&mut app, &ctx, true, |app| hold(app, a, 62));
        pass(&mut app, &ctx, true, |app| clicked(app, a, 62));
        let ons = calls(&app).iter().filter(|c| c.1 == Some(62) && c.2).count();
        assert_eq!(ons, 1, "{:?}", calls(&app));
    }

    #[test]
    fn a_logic_tick_ends_a_timed_note_on_time_and_any_note_while_hidden() {
        let (mut app, a, _) = app();
        let ctx = egui::Context::default();
        pass(&mut app, &ctx, true, |app| tap(app, a, 60, 100));
        tick(&mut app, false);
        assert_eq!(app.midi.audition.sounding(a), Some(60), "the tap is not over yet");
        app.uptime += TAP_SECS * 2.0;
        tick(&mut app, false);
        assert_eq!(app.midi.audition.sounding(a), None, "no UI pass needed to end it");
        // A key the pointer holds is kept by a visible window's ticks, and ends when it is hidden.
        pass(&mut app, &ctx, true, |app| hold(app, a, 62));
        tick(&mut app, false);
        assert_eq!(app.midi.audition.sounding(a), Some(62));
        tick(&mut app, true);
        assert_eq!(app.midi.audition.sounding(a), None);
    }

    #[test]
    fn a_note_that_cannot_sound_is_not_held_and_says_why() {
        let (mut app, a, _) = app();
        app.engine.live_audio = false;
        let ctx = egui::Context::default();
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), None, "nothing is lit as playing");
        assert!(app.ui.status.contains("not heard"), "the status line says the note is not heard: {}", app.ui.status);
    }

    #[test]
    fn a_note_the_full_queue_drops_is_reported_unsent_and_not_held() {
        let (mut app, a, _) = app();
        app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
        app.engine.live_audio = true;
        app.last_rev = app.engine.revision;
        let all_off = soundcraft_mix::AuditionEvent::AllOff;
        // The audio thread empties the queue on its own schedule: fill it right before each try.
        let fill = |app: &SoundApp| {
            let p = app.player.as_ref().expect("a player");
            while p.audition(a, all_off) {}
        };
        let reply = (0..5).find_map(|_| {
            fill(&app);
            let r = app.run("midi.audition", json!({"track": a.0, "note": 60, "on": true})).unwrap();
            (r["sent"] == false).then_some(r)
        });
        let reply = reply.expect("a note that does not fit in the queue is reported unsent");
        assert_eq!(reply["reason"], "queue_full", "{reply}");
        let ctx = egui::Context::default();
        let dropped = (62..67).any(|pitch| {
            fill(&app);
            pass(&mut app, &ctx, true, |app| hold(app, a, pitch));
            app.midi.audition.sounding(a).is_none()
        });
        assert!(dropped, "a key whose note was dropped is not lit as playing");
        assert!(app.ui.status.contains("not heard"), "and the status line says so: {}", app.ui.status);
    }
}
