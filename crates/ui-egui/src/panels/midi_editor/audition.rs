//! Hearing a note from the MIDI Editor: a piano key or a fret pressed with the pointer sounds on
//! the track's instrument until the button goes up or the pointer leaves it, and a note pressed in
//! the roll until the button goes up, at each new pitch a drag takes it to; one played from the keyboard (Enter) sounds
//! for [`TAP_SECS`]. Everything goes through `midi.audition`, as an agent's note would.
//!
//! Every note sounded is released. A pointer-held note has to be claimed again by its widget on
//! every UI pass ([`hold`], [`follow`]); [`settle`], at the end of each pass, releases one nobody claimed, so
//! the note also ends when its widget is no longer drawn: another view, another clip or track, the
//! editor closed. The window losing focus ends whatever sounds; a key still held then stays silent
//! until it is pressed again. Sounding a note releases the one
//! before, so at most one note is held at a time.

use crate::SoundApp;
use serde_json::json;
use soundcraft_engine::TransportRequest;
use soundcraft_model::TrackId;

/// How long a note played from the keyboard, or by a press and release in one frame, sounds.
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
    /// A Play, Stop or Locate, or the window losing focus, cut it off while a pointer still holds its key
    /// (egui reports the button as down without the focus too): it no longer sounds, and
    /// the pointer's claims keep it (dark) without striking it again until the key is let go.
    cut: bool,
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
        self.held.filter(|h| h.track == track && !h.cut).map(|h| h.pitch)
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

/// The pointer went down on a note in the roll: it sounds until no pass claims it ([`follow`]).
pub(super) fn press(app: &mut SoundApp, track: TrackId, pitch: u8, velocity: u8) {
    sound(app, track, pitch, velocity, None);
}

/// The pointer still holds the note it pressed ([`press`]), now at `pitch`: a new pitch sounds once.
/// A note that ended meanwhile, or could not sound, waits for a new press. While a Play, Stop or
/// Locate (any request but an audition) waits to go out, a new pitch is not struck: it would go
/// out behind that request and sound after it. A pass later the request has either cut the note,
/// which then stays silent, or is gone and the new pitch sounds.
pub(super) fn follow(app: &mut SoundApp, track: TrackId, pitch: u8, velocity: u8) {
    let pass = app.midi.audition.pass;
    let waits = app.engine.transport_requests.iter().any(|r| !matches!(r, TransportRequest::Audition { .. }));
    let Some(h) = app.midi.audition.held.as_mut().filter(|h| h.track == track && h.until.is_none()) else { return };
    h.claimed = pass;
    if h.pitch != pitch && !h.cut && !waits {
        press(app, track, pitch, velocity);
    }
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
        // Pending: it goes to the player at the end of the frame ([`dropped`] if it does not fit).
        Ok(v) if v["sent"] == true || v["pending"] == true => {
            app.midi.audition.held = Some(Held { track, pitch, until, claimed: pass, cut: false });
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
    // `run` sent it to the player already, or it is pending behind a Stop or a session update and
    // goes at the end of the frame; sending it from here would pass them.
}

/// The player's audition queue was full when the frame's waiting auditions went out: they were
/// dropped and the engine releases every auditioned note, so no key stays lit as sounding.
pub(crate) fn dropped(app: &mut SoundApp) {
    // A key a Stop cut stays claimed, dark, until it is let go: a drop changes nothing for it.
    if app.midi.audition.held.is_some_and(|h| !h.cut) {
        app.midi.audition.held = None;
        let why = crate::localization::text("Too many notes at once: the note is not heard").to_string();
        app.ui.status.clone_from(&why);
        app.midi.audition.told = Some(why);
    }
}

/// A Play, Stop or Locate went to the player: it resets the instruments and cancels the auditions
/// still waiting to go, so the note shown as sounding, whether it already sounded or was still
/// pending, is not heard any more and its key goes dark. Nothing to release. A key the pointer
/// still holds stays claimed, so it is not struck again until it is let go. Unless its note-on
/// is among `later`, the requests asked for after that command: it still reaches the
/// player, so it stays held, to be released in its turn.
pub(crate) fn cancelled(app: &mut SoundApp, later: &[TransportRequest]) {
    let Some(h) = app.midi.audition.held.as_mut() else { return };
    if asked_for(h, later) {
        return;
    }
    if h.until.is_none() {
        h.cut = true;
    } else {
        app.midi.audition.held = None;
    }
}

/// Whether the note-on of `h` is among `later`, transport requests still to run.
fn asked_for(h: &Held, later: &[TransportRequest]) -> bool {
    later.iter().any(|r| {
        matches!(*r, TransportRequest::Audition { track, note, velocity }
            if track == h.track && note == Some(h.pitch) && velocity > 0)
    })
}

/// A Locate while stopped only moves the insertion point: the player is not told, and resets
/// nothing. A note a pointer holds ends all the same, as with a Locate while playing. Its release
/// joins `waiting`, the auditions to send this frame, so it goes after a note-on still waiting
/// there. A timed note plays on: a fret written with Enter moves the insertion point itself.
pub(crate) fn located(app: &mut SoundApp, waiting: &mut Vec<TransportRequest>, later: &[TransportRequest]) {
    let Some(h) = app.midi.audition.held.as_mut().filter(|h| h.until.is_none() && !h.cut && !asked_for(h, later)) else { return };
    waiting.push(TransportRequest::Audition { track: h.track, note: Some(h.pitch), velocity: 0 });
    h.cut = true;
}

/// Release the note that sounds, if any.
pub(crate) fn release(app: &mut SoundApp) {
    if let Some(h) = app.midi.audition.held.take().filter(|h| !h.cut) {
        let _ = app.run("midi.audition", json!({"track": h.track.0, "note": h.pitch, "on": false}));
    }
}

/// End the note that sounds because the window lost the focus or was hidden. A key the pointer
/// holds stays claimed, dark, so the passes that go on claiming it do not strike it again.
fn silence(app: &mut SoundApp) {
    let held = app.midi.audition.held.filter(|h| h.until.is_none());
    release(app);
    app.midi.audition.held = held.map(|h| Held { cut: true, ..h });
}

/// A logic tick, also while the window is hidden and no UI pass runs: a timed note whose time is
/// up ends, and so does any note while the window is hidden, as no pass can claim it then.
/// Passes are counted by [`settle`] only.
pub(crate) fn tick(app: &mut SoundApp, hidden: bool) {
    let Some(h) = app.midi.audition.held else { return };
    if hidden {
        silence(app);
    } else if h.until.is_some_and(|t| app.uptime >= t) {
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
    if over {
        release(app);
    } else if !focused {
        silence(app);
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

    /// Give `app` a player that counts as a sounding output, as on a machine with an audio device.
    /// Without one (a CI runner) the player runs a silent clock, and the frame's transport pass
    /// would turn the engine's live audio off, so later notes would not sound at all.
    fn with_player(app: &mut SoundApp) {
        let mut player = soundcraft_playback::Player::new(app.engine.session_arc());
        player.silent = false;
        // The silent clock empties the audition queue every 10 ms, which on a loaded machine can
        // be between a test filling it and the note that should not fit: let nothing take notes.
        player.stop_clock_for_tests();
        app.player = Some(player);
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

    /// egui goes on reporting the button as down while the window is unfocused, so the key's
    /// widget goes on claiming the note.
    #[test]
    fn a_key_still_held_when_the_window_loses_focus_is_struck_once_and_waits_for_a_new_press() {
        let (mut app, a, _) = app();
        let ctx = egui::Context::default();
        let ons = |app: &SoundApp| calls(app).iter().filter(|c| c.2).count();
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        for _ in 0..10 {
            pass(&mut app, &ctx, false, |app| hold(app, a, 60));
            assert_eq!(app.midi.audition.sounding(a), None, "silent and dark without the focus");
        }
        assert_eq!(calls(&app), [(a.0, Some(60), true), (a.0, Some(60), false)], "struck once, released once");
        // The focus comes back with the button still down: silent until a new press.
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(ons(&app), 1);
        pass(&mut app, &ctx, true, |_| {});
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!((app.midi.audition.sounding(a), ons(&app)), (Some(60), 2), "a new press sounds");
        // Hidden with the button down, and shown again: the same.
        tick(&mut app, true);
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!((app.midi.audition.sounding(a), ons(&app)), (None, 2), "not struck again when the window is back");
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

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_timed_audition_releases_during_bounce_publication() {
        let (mut app, a, _) = app();
        let ctx = egui::Context::default();
        pass(&mut app, &ctx, true, |app| tap(app, a, 60, 100));
        assert_eq!(app.midi.audition.sounding(a), Some(60));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Mix.wav");
        crate::bounce::start(&mut app, &json!({"path": path, "start": 0, "end": 1024}));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !app.bounce.as_ref().is_some_and(|job| job.is_publishing()) {
            assert!(app.bounce.is_some() && std::time::Instant::now() < deadline, "{}", app.ui.status);
            crate::bounce::step(&mut app, &ctx);
        }
        assert!(app.run("midi.audition", json!({"track": a.0, "note": 62, "on": true})).is_err());
        app.uptime += TAP_SECS * 2.0;
        tick(&mut app, false);
        assert_eq!(app.midi.audition.sounding(a), None);
        assert_eq!(calls(&app), [(a.0, Some(60), true), (a.0, Some(60), false)]);
        assert!(app.bounce.as_ref().unwrap().is_publishing());
        // Keep polling the normal publication path; releasing a note must not prevent the
        // mix from finishing successfully.
        while app.bounce.is_some() {
            assert!(std::time::Instant::now() < deadline, "{}", app.ui.status);
            crate::bounce::step(&mut app, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(app.ui.status.starts_with("Bounced "), "{}", app.ui.status);
        assert!(path.exists());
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
        with_player(&mut app);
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
        // A fresh egui context takes a while to start its first passes (far longer on a loaded
        // machine), and the audio thread would empty the queue meanwhile: warm it up first, and
        // fill the queue inside the pass, right before the note is held.
        for _ in 0..2 {
            pass(&mut app, &ctx, true, |_| {});
        }
        let dropped = (62..82).any(|pitch| {
            pass(&mut app, &ctx, true, |app| {
                fill(app);
                hold(app, a, pitch);
            });
            app.midi.audition.sounding(a).is_none()
        });
        assert!(dropped, "a key whose note was dropped is not lit as playing");
        assert!(app.ui.status.contains("not heard"), "and the status line says so: {}", app.ui.status);
    }

    /// A full queue makes the engine release every auditioned note, whoever's note did not fit.
    #[test]
    fn a_held_key_goes_dark_when_someone_elses_note_overflows_the_queue() {
        let (mut app, a, b) = app();
        with_player(&mut app);
        app.engine.live_audio = true;
        app.last_rev = app.engine.revision;
        let ctx = egui::Context::default();
        // The audio thread empties the queue on its own schedule: fill it right before each try.
        let overflowed = (0..5).any(|_| {
            pass(&mut app, &ctx, true, |app| hold(app, a, 60));
            let p = app.player.as_ref().expect("a player");
            while p.audition(b, soundcraft_mix::AuditionEvent::AllOff) {}
            app.run("midi.audition", json!({"track": b.0, "note": 64, "on": true})).unwrap()["reason"] == "queue_full"
        });
        assert!(overflowed, "an agent's note does not fit in the queue");
        assert_eq!(app.midi.audition.sounding(a), None, "the key's own note was released with it");
        assert!(app.ui.status.contains("not heard"), "and the status line says so: {}", app.ui.status);
    }

    #[test]
    fn a_note_asked_for_after_a_stop_goes_out_after_it_and_is_not_told_as_sent_before() {
        let (mut app, a, _) = app();
        with_player(&mut app);
        app.engine.live_audio = true;
        app.last_rev = app.engine.revision;
        // One drain pass: Stop, then a note. The Stop has to reach the player first, or it would
        // cancel the note it was asked before.
        app.run("transport.stop", json!({})).unwrap();
        let reply = app.run("midi.audition", json!({"track": a.0, "note": 60, "on": true})).unwrap();
        assert_ne!(reply["sent"], true, "not in the player's queue yet: {reply}");
        assert_eq!(reply["pending"], true, "{reply}");
        let cuts = app.player.as_ref().map(soundcraft_playback::Player::audition_cuts);
        app.handle_transport(0.0);
        assert_ne!(app.player.as_ref().map(soundcraft_playback::Player::audition_cuts), cuts, "the Stop went out");
        assert!(
            app.engine.transport_requests.iter().any(|r| matches!(r, soundcraft_engine::TransportRequest::Audition { .. })),
            "and the note, asked for after it, still waits"
        );
        app.forward_auditions_in_frame();
        assert!(app.engine.transport_requests.is_empty(), "then it goes");
    }

    #[test]
    fn a_pending_note_the_full_queue_drops_later_does_not_stay_lit() {
        let (mut app, a, _) = app();
        with_player(&mut app);
        app.engine.live_audio = true;
        let ctx = egui::Context::default();
        let dropped = (60..65).any(|pitch| {
            // The engine is a revision ahead of the player: the note waits for the frame.
            app.last_rev = app.engine.revision.wrapping_sub(1);
            pass(&mut app, &ctx, true, |app| hold(app, a, pitch));
            assert_eq!(app.midi.audition.sounding(a), Some(pitch), "a pending note is lit while it waits");
            assert!(calls(&app).last().is_some_and(|c| c.2), "and was asked for");
            // At the end of the frame it goes after the session, into a queue that is full.
            app.last_rev = app.engine.revision;
            let p = app.player.as_ref().expect("a player");
            while p.audition(a, soundcraft_mix::AuditionEvent::AllOff) {}
            app.forward_auditions_in_frame();
            app.midi.audition.sounding(a).is_none()
        });
        assert!(dropped, "a note dropped after it was told as pending is not lit as playing");
        assert!(app.ui.status.contains("not heard"), "and the status line says so: {}", app.ui.status);
    }

    #[test]
    fn a_key_pressed_after_a_stop_waits_for_it_and_a_drop_then_turns_it_off() {
        let (mut app, a, _) = app();
        with_player(&mut app);
        app.engine.live_audio = true;
        app.last_rev = app.engine.revision;
        let ctx = egui::Context::default();
        let waiting =
            |app: &SoundApp| app.engine.transport_requests.iter().any(|r| matches!(r, soundcraft_engine::TransportRequest::Audition { .. }));
        // A Stop is asked for, then a key pressed in the same pass: the key's note waits for it.
        app.run("transport.stop", json!({})).unwrap();
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert!(waiting(&app), "the note does not go to the player before the Stop");
        assert_eq!(app.midi.audition.sounding(a), Some(60), "it is lit while it waits");
        app.handle_transport(0.0);
        app.forward_auditions_in_frame();
        assert!(!waiting(&app), "it goes after the Stop");
        // Again, with the player's queue full when the frame sends it: the key goes dark.
        let dropped = (62..67).any(|pitch| {
            app.run("transport.stop", json!({})).unwrap();
            pass(&mut app, &ctx, true, |app| hold(app, a, pitch));
            assert_eq!(app.midi.audition.sounding(a), Some(pitch));
            app.handle_transport(0.0);
            let p = app.player.as_ref().expect("a player");
            while p.audition(a, soundcraft_mix::AuditionEvent::AllOff) {}
            app.forward_auditions_in_frame();
            app.midi.audition.sounding(a).is_none()
        });
        assert!(dropped, "a pressed key whose note was dropped is not lit");
        assert!(app.ui.status.contains("not heard"), "{}", app.ui.status);
    }

    #[test]
    fn a_pending_key_a_second_stop_cancels_goes_dark() {
        let (mut app, a, _) = app();
        with_player(&mut app);
        app.engine.live_audio = true;
        app.last_rev = app.engine.revision;
        let ctx = egui::Context::default();
        // Stop, a key (pending behind it), Stop again, all before the frame sends them.
        app.run("transport.stop", json!({})).unwrap();
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), Some(60), "lit while it waits");
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        app.forward_auditions_in_frame();
        assert!(app.engine.transport_requests.is_empty(), "the second Stop cancelled the note");
        assert_eq!(app.midi.audition.sounding(a), None, "so its key is not lit");
    }

    /// Playback that ends by itself (a selection's end) stops the player without a Stop request:
    /// the instruments are reset all the same.
    #[test]
    fn a_key_held_when_playback_ends_by_itself_goes_dark_and_is_not_struck_again() {
        let (mut app, a, _) = app();
        with_player(&mut app);
        app.engine.live_audio = true;
        app.last_rev = app.engine.revision;
        let ctx = egui::Context::default();
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), Some(60));
        // The transport shows playing, the player has run to its end.
        app.engine.transport.playing = true;
        app.handle_transport(0.0);
        assert!(!app.engine.transport.playing, "playback ended");
        assert_eq!(app.midi.audition.sounding(a), None, "the Stop that ended it cut the note, so its key is not lit");
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), None, "still dark while the pointer holds it");
        let ons = calls(&app).iter().filter(|c| c.1 == Some(60) && c.2).count();
        assert_eq!(ons, 1, "and not struck again: {:?}", calls(&app));
    }

    /// The audio device is reopened (lost, reconnected, changed) while a key is held: the old
    /// player's Stop silenced the note, and the new player never had it.
    #[test]
    fn a_key_held_while_the_player_is_replaced_goes_dark_and_is_not_struck_again() {
        let (mut app, a, _) = app();
        with_player(&mut app);
        app.engine.live_audio = true;
        app.last_rev = app.engine.revision;
        let ctx = egui::Context::default();
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), Some(60));
        let mut player = soundcraft_playback::Player::new(app.engine.session_arc());
        player.silent = false;
        app.set_player(Some(player));
        assert_eq!(app.midi.audition.sounding(a), None, "the old player's Stop cut the note, so its key is not lit");
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), None, "still dark while the pointer holds it");
        let ons = calls(&app).iter().filter(|c| c.1 == Some(60) && c.2).count();
        assert_eq!(ons, 1, "and not struck again: {:?}", calls(&app));
        // Let go, press again: it sounds on the new player.
        pass(&mut app, &ctx, true, |_| {});
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), Some(60));
    }

    #[test]
    fn a_stop_darkens_a_held_key_whose_note_it_cut_and_does_not_strike_it_again() {
        let (mut app, a, _) = app();
        with_player(&mut app);
        app.engine.live_audio = true;
        app.last_rev = app.engine.revision;
        let ctx = egui::Context::default();
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert!(app.engine.transport_requests.is_empty(), "the note went straight to the player");
        assert_eq!(app.midi.audition.sounding(a), Some(60));
        // A Stop while the pointer still holds the key: it resets the instruments.
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        app.forward_auditions_in_frame();
        assert_eq!(app.midi.audition.sounding(a), None, "the Stop cut the note, so its key is not lit");
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), None, "still dark while the pointer holds it");
        let ons = |app: &SoundApp| calls(app).iter().filter(|c| c.1 == Some(60) && c.2).count();
        assert_eq!(ons(&app), 1, "and not struck again: {:?}", calls(&app));
        // Let go, press again: it sounds.
        pass(&mut app, &ctx, true, |_| {});
        pass(&mut app, &ctx, true, |app| hold(app, a, 60));
        assert_eq!(app.midi.audition.sounding(a), Some(60));
        assert_eq!(ons(&app), 2);
    }

    #[test]
    fn a_note_tapped_after_a_second_stop_still_sounds_and_is_released() {
        let (mut app, a, _) = app();
        with_player(&mut app);
        app.engine.live_audio = true;
        app.last_rev = app.engine.revision;
        let ctx = egui::Context::default();
        // Stop, tap C4, Stop, tap E4, all before the frame sends them: the second Stop cancels
        // C4, asked for before it, but not E4, asked for after it.
        app.run("transport.stop", json!({})).unwrap();
        pass(&mut app, &ctx, true, |app| tap(app, a, 60, 100));
        app.run("transport.stop", json!({})).unwrap();
        pass(&mut app, &ctx, true, |app| tap(app, a, 64, 100));
        app.handle_transport(0.0);
        app.forward_auditions_in_frame();
        assert!(app.engine.transport_requests.is_empty(), "E4 went to the player");
        assert_eq!(app.midi.audition.sounding(a), Some(64), "E4 sounds, so its key is lit");
        app.uptime += TAP_SECS * 2.0;
        tick(&mut app, false);
        assert_eq!(app.midi.audition.sounding(a), None);
        assert_eq!(calls(&app).last(), Some(&(a.0, Some(64), false)), "E4's tap ends with a release: {:?}", calls(&app));
    }
}
