use super::modifiers::{ALL_TRACKS, COUNT_UP, SELECTED_TRACKS};
use super::plugin_menu::{MenuSearch, Reach, styled_menu_row, track_reach};
use super::{Route, SoundApp, Track, TrackId, TrackKind, Ui, json};
use crate::controls::EditorUi as _;
use soundcraft_model::{BusId, Session};
use std::collections::HashSet;

pub(crate) fn route_name(app: &SoundApp, r: &Route) -> String {
    match r {
        Route::None => crate::localization::text("no output").to_string(),
        Route::Main => app.engine.session().outputs.first().map_or_else(|| crate::localization::text("Out 1-2").to_string(), |o| o.name.clone()),
        Route::Bus(b) => app.engine.session().bus(*b).map_or_else(|| "bus?".into(), |b| b.name.clone()),
        Route::Hardware(h) => h.clone(),
        // Input-side only: a multi-out instrument's auxiliary bus picked as a track input
        // (craft-libs scraft-format). Named by its track and output number.
        Route::Instrument { track, bus } => {
            let name = app.engine.session().track(*track).map_or_else(|| "?".into(), |t| t.name.clone());
            format!("{name} — Out {}", u16::from(*bus) + 1)
        }
    }
}

/// The name an output or send selector shows for `r`. A route to an output path this session does
/// not have (a deleted path in an older session, or an imported track's), or to one that does not
/// fit the device, is marked unavailable: it plays nothing. One on a device that was asked for but
/// has not asked for audio yet is marked "Opening": it may still be refused.
pub(crate) fn output_name(app: &SoundApp, r: &Route) -> String {
    let name = route_name(app, r);
    let Route::Hardware(path) = r else { return name };
    if output_missing(app, r) {
        return unavailable(&name);
    }
    let paths = &app.engine.session().outputs;
    let opening = paths.iter().position(|p| p.name.eq_ignore_ascii_case(path)).is_some_and(|index| output_opening(app, index));
    if opening { still_opening(&name) } else { name }
}

/// Whether `r` goes to an output path that the session or the interface doesn't have.
pub(crate) fn output_missing(app: &SoundApp, r: &Route) -> bool {
    matches!(r, Route::Hardware(path) if !output_available(app, path))
}

/// Whether this session has the output path `path` and it belongs to a connected output device.
/// With no device open, every path does.
pub(crate) fn output_available(app: &SoundApp, path: &str) -> bool {
    app.engine.session().outputs.iter().position(|p| p.name.eq_ignore_ascii_case(path)).is_some_and(|index| output_connected(app, index))
}

/// Frames the selector of a route that is unavailable: a narrow one cuts the word off after a long name.
pub(crate) fn frame_unavailable(p: &egui::Painter, r: egui::Rect) {
    p.rect_stroke(r.shrink(1.0), 2.0, egui::Stroke::new(2.0, crate::theme::Tokens::current().mute), egui::StrokeKind::Inside);
}

/// Whether output path `index` belongs to a connected output device. The main path always plays, on the first channels if
/// its own aren't there, and with no device open nothing is known to be missing.
fn output_connected(app: &SoundApp, index: usize) -> bool {
    index == 0 || on_path(app, index, crate::panels::more_outputs::connected)
}

/// Whether the device of output path `index` was asked for but has not answered yet: it may still be refused.
fn output_opening(app: &SoundApp, index: usize) -> bool {
    output_connected(app, index) && index != 0 && !on_path(app, index, crate::panels::more_outputs::confirmed)
}

/// `check` for the first channel and the channel count of output path `index`; false with no such path.
fn on_path(app: &SoundApp, index: usize, check: fn(&SoundApp, usize, usize) -> bool) -> bool {
    app.engine.session().outputs.get(index).is_some_and(|p| check(app, usize::from(p.first_channel), p.format.channels()))
}

/// The name of an input or output that this session uses and the interface doesn't have.
fn unavailable(name: &str) -> String {
    format!("{name} ({})", crate::localization::text("Unavailable"))
}

/// The name of an output whose device has not answered yet.
fn still_opening(name: &str) -> String {
    format!("{name} ({})", crate::localization::text("Opening"))
}

/// Whether `track` records (an audio track) or plays (an aux or folder) a hardware input: whether the interface has it is
/// then to be shown.
pub(crate) fn names_hardware_input(track: &Track) -> bool {
    (track.kind == soundcraft_model::TrackKind::Audio || soundcraft_mix::plays_live_input(track))
        && matches!(track.mixer.input, soundcraft_model::Route::Hardware(_))
}

/// Whether the interface lacks an input that the audio track `track` records, or that an aux or folder plays. A bus is
/// never missing, however wide the track is.
pub(crate) fn input_missing(app: &SoundApp, track: &Track) -> bool {
    names_hardware_input(track)
        && app
            .engine
            .device_inputs
            .is_some_and(|available| !soundcraft_engine::no_input::missing_inputs(&track.mixer.input, track.channels(), available).is_empty())
}

/// The first "Bus N" from the bus count on that no bus, track or output path is called, for New
/// Bus: a route names a bus or an output path, so the two never share a name.
pub(crate) fn free_bus_name(session: &soundcraft_model::Session) -> String {
    let taken = |name: &str| {
        session.busses.iter().any(|bus| bus.name.eq_ignore_ascii_case(name))
            || session.track_by_name(name).is_some()
            || session.outputs.iter().any(|path| path.name.eq_ignore_ascii_case(name))
    };
    (session.busses.len() + 1..).map(|n| format!("Bus {n}")).find(|name| !taken(name)).unwrap_or_else(|| "Bus".into())
}

/// The input selector's text on a MIDI or instrument track.
pub(crate) fn midi_input_name(app: &SoundApp, track: &Track) -> String {
    let input = soundcraft_model::MidiInput::of(&track.mixer.input);
    match (input.device, input.channel) {
        (None, None) => crate::localization::text("All MIDI").to_string(),
        (Some(d), None) => midi_device_label(app, d),
        (Some(d), Some(c)) => format!("{} ch {}", midi_device_label(app, d), c + 1),
        (None, Some(_)) => input.label(),
    }
}

/// How the MIDI input menu and selector show `device`: its name, or for the MIDI Keyboard
/// window's id the window's name ("MIDI Keyboard window" while a device of that name is listed).
fn midi_device_label(app: &SoundApp, device: &str) -> String {
    if device != crate::panels::windows::KEYBOARD_PORT {
        return device.to_string();
    }
    let name = crate::localization::text("MIDI Keyboard");
    let taken = app.midi_inputs.as_ref().is_some_and(|m| m.ports().iter().any(|p| p.name == name || p.name == "MIDI Keyboard"));
    if taken { crate::localization::text("MIDI Keyboard window") } else { name }.to_string()
}

/// The devices the MIDI input menu offers, each with whether it is connected: the enabled
/// devices, the MIDI Keyboard window (connected while it is open, #1752), and `current`, the
/// device the track listens to, which stays in the list while it is unplugged.
fn midi_input_devices(app: &SoundApp, current: Option<&str>) -> Vec<(String, bool)> {
    let Some(m) = &app.midi_inputs else {
        return current.map(|d| vec![(d.to_string(), false)]).unwrap_or_default();
    };
    let mut devices: Vec<(String, bool)> = m.ports().iter().filter(|p| p.enabled).map(|p| (p.name.clone(), p.open)).collect();
    let keyboard = crate::panels::windows::KEYBOARD_PORT;
    if !devices.iter().any(|(n, _)| n == keyboard) {
        devices.push((keyboard.to_string(), app.ui.show_midi_keyboard));
    }
    if let Some(d) = current
        && !devices.iter().any(|(n, _)| n == d)
    {
        devices.push((d.to_string(), false));
    }
    devices
}

/// Whether the MIDI input menu says no device was found: nothing is listed but the MIDI Keyboard
/// window, and the window is closed. While it is open it is a connected device (#1752).
fn no_device_found(devices: &[(String, bool)]) -> bool {
    devices.iter().all(|(n, open)| n == crate::panels::windows::KEYBOARD_PORT && !open)
}

/// The MIDI input menu of a MIDI or instrument track: a device (or all) and a channel (or all).
pub(crate) fn midi_input_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let Some(route) = app.engine.session().track(id).map(|t| t.mixer.input.clone()) else { return };
    let now = soundcraft_model::MidiInput::of(&route);
    let (device, channel) = (now.device.map(str::to_string), now.channel);
    let mut pick: Option<(Option<String>, Option<u8>)> = None;
    let devices = midi_input_devices(app, device.as_deref());
    ui.caption(egui::RichText::new(crate::localization::text("MIDI input")).strong());
    if ui.choice(device.is_none(), crate::localization::text("All devices")).clicked() {
        pick = Some((None, channel));
    }
    for (name, open) in &devices {
        let label = midi_device_label(app, name);
        let text = if *open { label } else { crate::localized_format!("{name} (not connected)", name = label) };
        if ui.choice(device.as_deref() == Some(name.as_str()), text).clicked() {
            pick = Some((Some(name.clone()), channel));
        }
    }
    if no_device_found(&devices) {
        ui.caption(egui::RichText::new(crate::localization::text("No MIDI input device found")).weak());
    }
    ui.rule();
    ui.caption(egui::RichText::new(crate::localization::text("Channel")).strong());
    egui::Grid::new(("midi-channel", id.0)).spacing(egui::vec2(2.0, 2.0)).show(ui, |ui| {
        if ui.choice(channel.is_none(), crate::localization::text("All")).clicked() {
            pick = Some((device.clone(), None));
        }
        ui.end_row();
        for ch in 0..16u8 {
            if ui.choice(channel == Some(ch), format!("{:>2}", ch + 1)).clicked() {
                pick = Some((device.clone(), Some(ch)));
            }
            if ch % 8 == 7 {
                ui.end_row();
            }
        }
    });
    if let Some((device, channel)) = pick {
        let input = match (soundcraft_model::MidiInput { device: device.as_deref(), channel }).route() {
            Route::Hardware(h) => h,
            _ => "none".to_string(),
        };
        // A bus may have the name of this device and channel; this menu has no bus rows.
        let _ = app.run("track.input", json!({"track": id.0, "input": input, "hardware": true}));
    }
}

/// The MIDI output selector of a MIDI or instrument track, as the Edit window draws it, or the output selector of a Mix
/// strip, which has the MIDI output in it.
pub(crate) struct MidiOutputSelector {
    /// "UM-ONE ch 1", with "(unavailable)" when that port is missing, or "No MIDI output".
    pub text: String,
    /// The chosen port is unavailable: the selector takes the warning colour the Playback Engine
    /// window gives a MIDI device that could not be opened, so it shows without opening the menu.
    pub missing: bool,
    /// The selector shows an audio output that isn't there: it is framed ([`frame_unavailable`]).
    pub audio_missing: bool,
    /// The full text on hover, for a strip too narrow to show it: "MIDI output: Gone ch 3
    /// (unavailable)".
    pub tooltip: String,
}

pub(crate) fn midi_output_selector(app: &SoundApp, track: &Track) -> MidiOutputSelector {
    let out = soundcraft_model::MidiOutput::of(&app.engine.session().edit, track.id);
    let missing = out.is_some_and(|out| app.midi_output_missing(out.device) == Some(true));
    let text = match out {
        None => crate::localization::text("No MIDI output").to_string(),
        Some(out) if missing => crate::localized_format!("{name} (unavailable)", name = out.label()),
        Some(out) => out.label(),
    };
    let tooltip = if out.is_some() {
        crate::localized_format!("MIDI output: {output}", output = text)
    } else {
        crate::localization::text("MIDI output").to_string()
    };
    MidiOutputSelector { text, missing, audio_missing: false, tooltip }
}

/// The output selector of a Mix strip: the track's audio output, and after it the port and channel a MIDI or instrument
/// track plays to. A MIDI track with no instrument makes no sound of its own, so it shows only the port.
pub(crate) fn strip_output(app: &SoundApp, track: &Track, hovered: bool) -> MidiOutputSelector {
    let audio = output_name(app, &track.mixer.output);
    let plays_out = track.kind.is_midi() && soundcraft_model::MidiOutput::of(&app.engine.session().edit, track.id).is_some();
    if plays_out && track.kind == TrackKind::Midi && track.instrument.is_none() {
        return midi_output_selector(app, track);
    }
    let audio_missing = output_missing(app, &track.mixer.output);
    let details = app.player.as_ref().filter(|_| hovered).and_then(|player| route_details(app, track, false, player.device_channel_names()));
    if !plays_out {
        let tooltip = details.unwrap_or_else(|| if audio_missing { audio.clone() } else { crate::localization::text("Output").to_string() });
        return MidiOutputSelector { text: audio, missing: false, audio_missing, tooltip };
    }
    let midi = midi_output_selector(app, track);
    let tooltip = format!("{}\n{}", crate::localized_format!("Output: {output}", output = details.as_deref().unwrap_or(&audio)), midi.tooltip);
    MidiOutputSelector { text: format!("{audio} + {}", midi.text), missing: midi.missing, audio_missing, tooltip }
}

/// The row of a MIDI or instrument track's output menu that opens its MIDI output menu, with the port and channel now
/// chosen. It stays open for a channel after a port.
fn midi_output_submenu(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let Some(label) = app.engine.session().track(id).filter(|t| t.kind.is_midi()).map(|t| midi_output_selector(app, t).tooltip) else { return };
    let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let (button, open) = egui::containers::menu::SubMenuButton::new(label).config(config).ui(ui, |ui| midi_output_menu(app, ui, id));
    ui.ctx().accesskit_node_builder(button.id, |node| node.set_expanded(open.is_some()));
    ui.rule();
}

/// The MIDI output menu of a MIDI or instrument track: no output, or one port and one of its 16
/// channels. A channel another track already plays to on that port says "in use".
pub(crate) fn midi_output_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let session = app.engine.session_arc();
    let now = soundcraft_model::MidiOutput::of(&session.edit, id);
    let (device, channel) = (now.map(|o| o.device.to_string()), now.map(|o| o.channel));
    let mut pick: Option<Option<(String, u8)>> = None;
    // The ports are listed while a menu is open; the first list comes on the next frame.
    app.midi_output_menu_open = true;
    let listed = app.midi_output_ports.clone();
    if listed.is_none() {
        ui.ctx().request_repaint();
    }
    let mut ports: Vec<(String, bool)> =
        listed.as_ref().and_then(|l| l.as_ref().ok()).map(|l| l.iter().map(|n| (n.clone(), true)).collect()).unwrap_or_default();
    // A port the track plays to stays in the list while it is unplugged.
    if let Some(d) = &device
        && !ports.iter().any(|(n, _)| n == d)
    {
        ports.push((d.clone(), false));
    }
    let choices = crate::controls::MenuChoices::new(ui);
    ui.strong(crate::localization::text("MIDI output"));
    if choices.choice(ui, device.is_none(), crate::localization::text("No MIDI output")).clicked() {
        pick = Some(None);
    }
    for (name, open) in &ports {
        let text = if *open { name.clone() } else { crate::localized_format!("{name} (unavailable)", name = name) };
        if choices.choice(ui, device.as_deref() == Some(name.as_str()), &text).clicked() {
            pick = Some(Some((name.clone(), channel.unwrap_or(0))));
        }
    }
    match &listed {
        Some(Err(why)) => {
            ui.weak(crate::localization::error_text(why));
        }
        Some(Ok(_)) if ports.is_empty() => {
            ui.weak(crate::localization::text("No MIDI output port found"));
        }
        _ => {}
    }
    ui.rule();
    ui.strong(crate::localization::text("Channel"));
    // Channels other tracks already play to on this port.
    let used: Vec<u8> = soundcraft_model::MidiOutput::all(&session.edit)
        .filter(|(t, out)| *t != id && Some(out.device) == device.as_deref() && session.track(*t).is_some_and(|t| t.kind.is_midi()))
        .map(|(_, out)| out.channel)
        .collect();
    ui.add_enabled_ui(device.is_some(), |ui| {
        egui::Grid::new(("midi-output-channel", id.0)).spacing(egui::vec2(2.0, 2.0)).show(ui, |ui| {
            for ch in 0..16u8 {
                let text = if used.contains(&ch) { crate::localized_format!("{n} (in use)", n = ch + 1) } else { format!("{:>2}", ch + 1) };
                if choices.choice(ui, channel == Some(ch), &text).clicked()
                    && let Some(d) = &device
                {
                    pick = Some(Some((d.clone(), ch)));
                }
                if ch % 4 == 3 {
                    ui.end_row();
                }
            }
        });
    });
    if let Some(choice) = pick {
        let output = choice.map_or_else(|| "none".to_string(), |(d, ch)| soundcraft_model::MidiOutput { device: &d, channel: ch }.route());
        let _ = app.run("track.midi_output", json!({"track": id.0, "output": output}));
    }
}

/// The MIDI output menu under `resp`.
pub(crate) fn midi_output_popup(app: &mut SoundApp, resp: &egui::Response, id: TrackId) {
    egui::Popup::menu(resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| midi_output_menu(app, ui, id));
}

pub(crate) fn input_name(app: &SoundApp, track: &Track) -> String {
    if track.kind.is_midi() {
        midi_input_name(app, track)
    } else if track.mixer.input == Route::None {
        crate::localization::text("no input").to_string()
    } else {
        let name = route_name(app, &track.mixer.input);
        if input_missing(app, track) { unavailable(&name) } else { name }
    }
}

/// The Track submenu of an output or send menu: the tracks `source` can feed through a bus
/// (`track.route_to_track`). Returns the picked track. With none to offer it is shown disabled,
/// with the reason on hover.
pub(crate) fn track_submenu(app: &SoundApp, ui: &mut Ui, source: TrackId) -> Option<TrackId> {
    let destinations = track_destinations(app.engine.session(), source);
    let label = crate::localization::text("Track");
    if destinations.is_empty() {
        ui.add_enabled(false, crate::controls::Action::new(label)).on_disabled_hover_text(crate::localization::text(
            "No Aux Input or Routing Folder track on a bus or no input that can take this track without a loop",
        ));
        return None;
    }
    let mut picked = None;
    // A long list scrolls, as the bus lists do, rather than run off the screen.
    let track = ui.menu_button(label, |ui| {
        egui::ScrollArea::vertical().id_salt(("track-destinations", source.0)).max_height(420.0).show(ui, |ui| {
            for (d, name) in &destinations {
                if ui.action(name).clicked() {
                    picked = Some(*d);
                    ui.close();
                }
            }
        });
    });
    ui.ctx().accesskit_node_builder(track.response.id, |node| {
        node.set_expanded(track.inner.is_some());
    });
    picked
}

/// The tracks `source` can be routed into through a bus, with their names, in track order.
fn track_destinations(s: &soundcraft_model::Session, source: TrackId) -> Vec<(TrackId, String)> {
    soundcraft_engine::cmd::route_to_track_destinations(s, source).into_iter().filter_map(|d| s.track(d).map(|t| (d, t.name.clone()))).collect()
}

/// The input or output menu under `resp`. It closes only on a click outside, so its bus search
/// field can be typed in.
pub(crate) fn route_popup(app: &mut SoundApp, resp: &egui::Response, id: TrackId, input: bool) {
    let midi = input && app.engine.session().track(id).is_some_and(|t| t.kind.is_midi());
    let popup = egui::Popup::menu(resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let input_key = popup.get_id().with("input_layout");
    let was_open = popup.is_open();
    popup.show(|ui| {
        if midi {
            midi_input_menu(app, ui, id);
            return;
        }
        // The input is read anew when the selector opens, not on each frame of the popup, and in
        // the background: what is known shows meanwhile. The output selector lists the output
        // paths, whatever the device's width.
        let (channels, names) = if input {
            if !was_open {
                ui.data_mut(|data| data.remove::<Looked>(input_key));
            }
            let again = looks_anew(app, ui, input_key);
            if app.read_input(again) {
                ui.ctx().request_repaint_after(ANSWER_CHECK);
            }
            app.available_input_layout()
        } else {
            (0, app.player.as_ref().map(|player| player.device_channel_names().to_vec()).unwrap_or_default())
        };
        route_menu(app, ui, id, input, channels, &names);
    });
}

/// The output paths a track output or send selector lists, as (label, the name `track.output` or
/// `mix.send` is given): the main path, then the other paths in I/O Setup that a connected device
/// has the channels for. Only the paths I/O Setup holds are offered; Default there makes one for
/// every pair of the device. The path in use (`current`) stays when it doesn't fit, marked
/// unavailable. A path whose device has not answered yet is labelled "Opening", and can still be
/// chosen.
pub(crate) fn output_path_choices(app: &SoundApp, current: Option<&Route>) -> Vec<(String, String)> {
    output_path_rows(app, current).into_iter().map(|(label, value, ..)| (label, value)).collect()
}

/// [`output_path_choices`], each with the first hardware output (from 0) and the number of outputs
/// it plays on.
fn output_path_rows(app: &SoundApp, current: Option<&Route>) -> Vec<(String, String, usize, usize)> {
    let session = app.engine.session();
    let main_name = session.outputs.first().map_or_else(|| "Out 1-2".to_string(), |o| o.name.clone());
    let (main_first, main_width) = main_span(app);
    let mut rows = vec![(main_name, "main".to_string(), main_first, main_width)];
    rows.extend(session.outputs.iter().enumerate().skip(1).filter_map(|(index, path)| {
        let used = matches!(current, Some(Route::Hardware(name)) if name.eq_ignore_ascii_case(&path.name));
        let label = match (output_connected(app, index), used) {
            // It may still be refused: say so, as I/O Setup does.
            (true, _) if output_opening(app, index) => still_opening(&path.name),
            (true, _) => path.name.clone(),
            (false, true) => unavailable(&path.name),
            (false, false) => return None,
        };
        Some((label, path.name.clone(), usize::from(path.first_channel), path.format.channels()))
    }));
    rows
}

/// The first channel (from 0) and the number of channels of the main device that the main mix plays
/// on: its path's, or from channel 0 when it does not fit there, folded to stereo or mono on a
/// device narrower than the mix. With no device, what the session says.
pub(crate) fn main_span(app: &SoundApp) -> (usize, usize) {
    let session = app.engine.session();
    let mix = soundcraft_mix::main_channels(session);
    match app.player.as_ref().map(|player| usize::from(player.main_device_channels)).filter(|&device| device > 0) {
        Some(device) => (soundcraft_mix::main_first_channel(session, device), if mix <= device { mix } else { device.min(2) }),
        None => (session.outputs.first().map_or(0, |path| usize::from(path.first_channel)), mix),
    }
}

/// What other tracks than `id` have as their input (`input`) or as their output, by the names the commands take: the
/// hardware paths, then the busses. A bus may have the name of a hardware input.
fn used_by_others(s: &soundcraft_model::Session, id: TrackId, input: bool) -> (HashSet<String>, HashSet<String>) {
    let (mut paths, mut busses) = (HashSet::new(), HashSet::new());
    // A MIDI or instrument track's input is a MIDI device and channel. A track with no audio path has the default routes
    // without using them, but the instrument of a MIDI track plays into the track's output.
    let used = |t: &Track| if input { t.kind.is_audio_path() && !t.kind.is_midi() } else { t.kind.is_audio_path() || t.instrument.is_some() };
    for t in s.tracks.iter().filter(|t| t.id != id && used(t)) {
        match if input { &t.mixer.input } else { &t.mixer.output } {
            Route::Bus(b) => busses.extend(s.bus(*b).map(|b| b.name.clone())),
            Route::Hardware(h) if input => {
                paths.extend(soundcraft_engine::no_input::numbered_inputs(h, t.format.channels()).map(|i| format!("In {i}")));
            }
            Route::Main if !input => paths.extend(["main".to_string()]),
            Route::Hardware(h) if s.outputs.first().is_some_and(|o| o.name.eq_ignore_ascii_case(h)) => paths.extend(["main".to_string()]),
            Route::Hardware(h) => paths.extend(s.outputs.iter().find(|o| o.name.eq_ignore_ascii_case(h)).map(|o| o.name.clone())),
            Route::Main | Route::Instrument { .. } | Route::None => {}
        }
    }
    (paths, busses)
}

/// The device's name for `width` channels from `first` (0-based): "ADAT 1", "Analog 1-2",
/// "Analog 8–Mic 9" for a pair across two groups, or every group of a wider span: "Phones 11-12,
/// AES L-R, ADAT 1-2". `None` when the device leaves any of them unnamed or names them only by
/// number.
pub(crate) fn channel_span(names: &[String], first: usize, width: usize) -> Option<String> {
    let span = names.get(first..first.checked_add(width)?)?;
    fn named(name: &str) -> Option<&str> {
        let name = name.trim();
        (!name.is_empty() && !name.chars().all(|c| c.is_ascii_digit())).then_some(name)
    }
    let group = |name: &str| name.rsplit_once(' ').map(|(group, _)| group.to_string());
    // Each run of channels of one group: its first name, and the number of its last channel.
    let mut runs: Vec<(&str, Option<&str>)> = Vec::new();
    for name in span {
        let name = named(name)?;
        match (runs.last_mut(), name.rsplit_once(' ')) {
            (Some((first, last)), Some((same, number))) if group(first).as_deref() == Some(same) => *last = Some(number),
            _ => runs.push((name, None)),
        }
    }
    match runs.as_slice() {
        [] => None,
        [(a, None), (b, None)] if width == 2 => Some(format!("{a}–{b}")),
        _ => Some(
            runs.iter()
                .map(|(first, last)| last.map_or_else(|| (*first).to_string(), |last| format!("{first}-{last}")))
                .collect::<Vec<_>>()
                .join(", "),
        ),
    }
}

/// A path's row of the input or output menu, as (label, the route the command is given, the names
/// of its channels): the label is [`with_channel_names`], and the search also finds each channel's
/// own name, one per line.
fn named_row(label: String, value: String, names: &[String], first: usize, width: usize) -> (String, String, String) {
    if names.is_empty() {
        return (label, value, String::new());
    }
    let channels = names.iter().skip(first).take(width).map(|name| name.trim()).collect::<Vec<_>>().join("\n");
    (with_channel_names(label, names, first, width), value, channels)
}

/// `label` followed by the device's name for its channels: "In 15 (ADAT 1)". Only the menu and
/// tooltip text change; the route keeps the numbered name, so sessions open the same on any
/// interface.
fn with_channel_names(label: String, names: &[String], first: usize, width: usize) -> String {
    match channel_span(names, first, width) {
        Some(name) if !name.eq_ignore_ascii_case(&label) => format!("{label} ({name})"),
        _ => label,
    }
}

/// The route a selector shows, followed by the device's names for its channels: "In 15 (ADAT 1)",
/// "Cue (Phones 9-10)". The closed selector keeps showing the path name alone, so it reads the same
/// on any interface; the device's names appear in this tooltip instead. `None` for a bus, a MIDI
/// input, no input, or when the device does not name every one of the channels. `names` are the
/// device's names in that direction.
pub(crate) fn route_details(app: &SoundApp, track: &Track, input: bool, names: &[String]) -> Option<String> {
    let session = app.engine.session();
    let (label, first, width) = if input {
        if track.kind.is_midi() {
            return None;
        }
        let Route::Hardware(route) = &track.mixer.input else { return None };
        // The channel a saved spelling really takes: an aux or folder track plays it live, an
        // audio track records it.
        let first = if soundcraft_mix::reads_bus(track) {
            soundcraft_mix::live_input_start(route)?
        } else {
            soundcraft_engine::no_input::recorded_input_start(route)
        };
        // A mono device feeds every channel of a track routed to its first input.
        let width = if first == 0 && names.len() == 1 { 1 } else { track.channels().max(1) };
        (input_name(app, track), first, width)
    } else {
        let label = route_name(app, &track.mixer.output);
        match &track.mixer.output {
            Route::Main => {
                let (first, width) = main_span(app);
                (label, first, width)
            }
            Route::Hardware(name) => {
                let (index, path) = session.outputs.iter().enumerate().find(|(_, path)| path.name.eq_ignore_ascii_case(name))?;
                // The first path by its name is the main mix.
                let (first, width) = if index == 0 { main_span(app) } else { (usize::from(path.first_channel), path.format.channels()) };
                (label, first, width)
            }
            _ => return None,
        }
    };
    let detailed = with_channel_names(label.clone(), names, first, width);
    (detailed != label).then_some(detailed)
}

/// When a selector last showed the audio input: the pass, and the devices' generation then.
type Looked = (u64, u64);

/// How often a selector that waits for the input to be read looks for the answer.
const ANSWER_CHECK: std::time::Duration = std::time::Duration::from_millis(100);

/// Whether the selector at `key` has just begun to show the audio input, so the input is to be
/// read again: it did not show it in the pass before, or the audio devices have been replaced
/// since. Nothing is remembered while an input is open (it answers itself) or while the output
/// device has not answered (nothing is read then).
fn looks_anew(app: &SoundApp, ui: &Ui, key: egui::Id) -> bool {
    if app.recorder.is_some() || !app.input_answers() {
        ui.data_mut(|data| data.remove::<Looked>(key));
        return false;
    }
    let (pass, generation) = (ui.ctx().cumulative_pass_nr(), app.input_generation());
    let kept = ui.data(|data| data.get_temp::<Looked>(key)).is_some_and(|(asked, of)| asked + 1 >= pass && of == generation);
    ui.data_mut(|data| data.insert_temp(key, (pass, generation)));
    !kept
}

/// The tooltip of a track's input or output selector at `rect`: [`route_details`] while the
/// pointer is over it, else `fallback` ("Input" or "Output", translated). With no input open the
/// input's names are read in the background, once per hover (on Core Audio on macOS only; other
/// audio systems give no names, and the device is not asked): `fallback` shows until the first
/// answer.
pub(crate) fn selector_tooltip(app: &mut SoundApp, ui: &Ui, rect: egui::Rect, track: &Track, input: bool, fallback: &str) -> String {
    tooltip_reading(app, ui, rect, track, input, fallback, SoundApp::read_input_names)
}

/// [`selector_tooltip`], having the input read with `read` ([`SoundApp::read_input_names`]).
fn tooltip_reading(
    app: &mut SoundApp,
    ui: &Ui,
    rect: egui::Rect,
    track: &Track,
    input: bool,
    fallback: &str,
    read: impl FnOnce(&mut SoundApp, bool) -> bool,
) -> String {
    // One mark for each selector drawn: the Edit window and a Mix window of its own show the same
    // track, and the one without the pointer must not clear the other's.
    let key = ui.scope_id().with(("route-selector-names", ui.ctx().viewport_id(), track.id.0, input));
    if !ui.rect_contains_pointer(rect) {
        ui.data_mut(|data| data.remove::<Looked>(key));
        return fallback.to_string();
    }
    let names = if input {
        let again = looks_anew(app, ui, key);
        if read(app, again) {
            ui.ctx().request_repaint_after(ANSWER_CHECK);
        }
        app.available_input_channel_names()
    } else {
        app.player.as_ref().map(|player| player.device_channel_names().to_vec()).unwrap_or_default()
    };
    route_details(app, track, input, &names).unwrap_or_else(|| fallback.to_string())
}

/// A path's row in the input or output menu, drawn by `draw`. One that another track uses is bold, and a screen reader
/// says so.
fn path_row(ui: &mut Ui, label: &str, used: bool, draw: impl FnOnce(&mut Ui, egui::RichText) -> egui::Response) -> bool {
    let text = egui::RichText::new(label);
    let row = draw(ui, if used { text.family(egui::FontFamily::Name("bold".into())) } else { text });
    if used {
        ui.ctx().accesskit_node_builder(row.id, |node| node.set_description(crate::localization::text("Used by another track")));
    }
    row.clicked()
}

/// Whether the numbered input paths `a` and `b` are the same inputs on a track `width` channels wide: a stereo track on
/// `In 3`, as older sessions have it, records inputs 3 and 4 as one on `In 3-4` does.
fn same_inputs(a: &str, b: &str, width: usize) -> bool {
    let inputs = soundcraft_engine::no_input::numbered_inputs(a, width);
    !inputs.is_empty() && inputs == soundcraft_engine::no_input::numbered_inputs(b, width)
}

/// Input or output menu: no route and buses on both, plus the hardware inputs, or the output paths in I/O Setup and
/// the Track submenu (not on a Master fader, whose output can't go to a track). `channels` is the device's input count (0 when unknown). Its search field takes typing at once
/// and finds any of them, not just the buses: the tracks an output can go into show as "Track: name" rows.
/// `names` are the device's names for the channels in that direction (see [`channel_span`]).
fn route_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, input: bool, channels: usize, names: &[String]) {
    let hint = crate::localization::text(if input { "Search inputs…" } else { "Search outputs…" });
    let search = MenuSearch::show(ui, egui::Id::unique(("route-search", id.0, input)), hint);
    let many = many_tracks_hint(input, ui.ctx().os().is_mac());
    let _ = ui.ctx().accesskit_node_builder(search.field_id(), |node| node.set_description(many.as_str()));
    // Room for the search field and, below the list, the "new bus" row and how to route more tracks.
    let list_height = (ui.ctx().content_rect().height() - 150.0).clamp(48.0, 420.0);
    let busses: Vec<String> = app.engine.session().busses.iter().map(|b| b.name.clone()).collect();
    // (label, the route the command is given, its channels' names)
    let none = crate::localization::text(if input { "no input" } else { "no output" }).to_string();
    let mut fixed = vec![(none, "none".to_string(), String::new())];
    let width = app.engine.session().track(id).map_or(1, |track| track.channels().max(1));
    if input {
        let highest = match channels {
            // Not known: the usual ones, and the first path of a wider track, which a new one gets too.
            0 => soundcraft_engine::no_input::NUMBERED_INPUT_COUNT.max(width),
            // A one-channel input records on every channel of a track that starts at In 1.
            1 => width,
            known => known,
        };
        let named_width = if channels == 1 { 1 } else { width };
        fixed.extend((width..=highest).map(|last| {
            let first = last + 1 - width;
            let (label, value) = if width == 1 {
                (crate::localized_format!("In {}", first), format!("In {first}"))
            } else {
                (crate::localized_format!("In {}-{}", first, last), format!("In {first}-{last}"))
            };
            named_row(label, value, names, first - 1, named_width)
        }));
        if let Some(track) = app.engine.session().track(id)
            && let Route::Hardware(name) = &track.mixer.input
            && !fixed.iter().any(|(_, value, _)| value.eq_ignore_ascii_case(name) || same_inputs(value, name, width))
        {
            fixed.push((unavailable(name), name.clone(), String::new()));
        }
    } else {
        let current = app.engine.session().track(id).map(|track| track.mixer.output.clone());
        fixed.extend(
            output_path_rows(app, current.as_ref()).into_iter().map(|(label, value, first, width)| named_row(label, value, names, first, width)),
        );
    }
    let to_tracks = !input && app.engine.session().track(id).is_some_and(|track| soundcraft_engine::cmd::output_routes_to_track(track.kind));
    let (used_paths, used_busses) = used_by_others(app.engine.session(), id, input);
    // A row of several inputs is used when another track has any of them.
    let path_used = |value: &str| {
        used_paths.contains(value)
            || input && soundcraft_engine::no_input::numbered_inputs(value, width).any(|i| used_paths.contains(&format!("In {i}")))
    };
    let row = |ui: &mut Ui, highlighted: bool, label: &str, used: bool| path_row(ui, label, used, |ui, text| styled_menu_row(ui, highlighted, text));
    if search.typing() {
        // The fixed rows come first. A bus may have the name of a hardware input, so those rows say which they are.
        let found = |label: &str, channels: &str| search.matches(label) || search.matches(channels);
        let fixed_rows = fixed.iter().filter(|(l, _, channels)| found(l, channels)).count();
        let fixed = fixed.iter().filter(|(l, _, channels)| found(l, channels)).map(|(label, value, _)| (label, value, path_used(value)));
        let busses = busses.iter().filter(|b| search.matches(b)).map(|b| (b, b, used_busses.contains(b)));
        let visible: Vec<(&String, &String, bool)> = fixed.chain(busses).collect();
        // The tracks the output can go into through a bus, found by name like the rest.
        let tracks: Vec<(TrackId, String)> = if to_tracks {
            track_destinations(app.engine.session(), id).into_iter().filter(|(_, name)| search.matches(name)).collect()
        } else {
            Vec::new()
        };
        let track_label = crate::localization::text("Track");
        let rows = visible.len() + tracks.len();
        let picked = search.rows(ui, rows, list_height, |ui, i, highlighted| match visible.get(i) {
            Some((l, _, used)) => row(ui, highlighted, l, *used),
            None => tracks.get(i - visible.len()).is_some_and(|(_, name)| row(ui, highlighted, &format!("{track_label}: {name}"), false)),
        });
        if let Some((i, (_, value, _))) = picked.and_then(|i| Some((i, visible.get(i)?))) {
            let hardware = input && i < fixed_rows && value.as_str() != "none";
            assign_route(app, ui, id, input, value, hardware, i >= fixed_rows);
            ui.close();
        } else if let Some((destination, _)) = picked.and_then(|i| tracks.get(i.checked_sub(visible.len())?)) {
            assign_to_track(app, ui, id, *destination);
            ui.close();
        }
        ui.rule();
        ui.caption(egui::RichText::new(many).small().weak());
        return;
    }
    if !input {
        midi_output_submenu(app, ui, id);
    }
    let mut picked = None;
    let bus_label = crate::localization::text("Bus");
    let mut bus_picked = false;
    if input {
        // One list for all of it, so the inputs of a wide interface and the buses below them can both be reached.
        egui::ScrollArea::vertical().id_salt("route_paths").max_height(list_height).show(ui, |ui| {
            for (label, value, _) in &fixed {
                if path_row(ui, label, path_used(value), |ui, text| ui.action(text)) {
                    picked = Some(value);
                }
            }
            ui.rule();
            ui.caption(egui::RichText::new(bus_label).strong());
            for bus in &busses {
                if row(ui, false, bus, used_busses.contains(bus)) {
                    picked = Some(bus);
                    bus_picked = true;
                }
            }
        });
    } else {
        let (no_output, paths) = fixed.split_at(1);
        for (label, value, _) in no_output {
            if path_row(ui, label, false, |ui, text| ui.action(text)) {
                picked = Some(value);
            }
        }
        let output = ui.menu_button(crate::localization::text("Output"), |ui| {
            egui::ScrollArea::vertical().id_salt("route_paths").max_height(list_height).show(ui, |ui| {
                for (label, value, _) in paths {
                    if path_row(ui, label, path_used(value), |ui, text| ui.action(text)) {
                        picked = Some(value);
                    }
                }
            });
        });
        ui.ctx().accesskit_node_builder(output.response.id, |node| {
            node.set_expanded(output.inner.is_some());
        });
        ui.rule();
        if !busses.is_empty() {
            let bus = ui.menu_button(bus_label, |ui| {
                if let Some(bus) = search
                    .rows(ui, busses.len(), 420.0, |ui, i, highlighted| {
                        busses.get(i).is_some_and(|b| row(ui, highlighted, b, used_busses.contains(b)))
                    })
                    .and_then(|i| busses.get(i))
                {
                    picked = Some(bus);
                    bus_picked = true;
                }
            });
            ui.ctx().accesskit_node_builder(bus.response.id, |node| {
                node.set_expanded(bus.inner.is_some());
            });
        }
    }
    if let Some(value) = picked {
        // An input row other than "no input" is a hardware input, whatever bus has its name.
        let hardware = input && !bus_picked && value.as_str() != "none";
        assign_route(app, ui, id, input, value, hardware, bus_picked);
        ui.close();
        return;
    }
    if to_tracks && let Some(destination) = track_submenu(app, ui, id) {
        assign_to_track(app, ui, id, destination);
        ui.close();
    }
    if ui.action(crate::localization::text("new bus...")).clicked() {
        let name = free_bus_name(app.engine.session());
        assign_route(app, ui, id, input, &name, false, true);
        ui.close();
    }
    ui.rule();
    ui.caption(egui::RichText::new(many).small().weak());
}

/// How to route more tracks than the clicked one, as the menu and its search field say it.
fn many_tracks_hint(input: bool, mac: bool) -> String {
    let (selected, all) = (SELECTED_TRACKS.label(mac), ALL_TRACKS.label(mac));
    if input {
        crate::localized_format!(
            "Hold {all} while choosing to set all tracks, {selected} the selected ones.\nAdd {count} to count the inputs up from this track.",
            all = all,
            selected = selected,
            count = COUNT_UP.label(mac)
        )
    } else {
        crate::localized_format!("Hold {all} while choosing to set all tracks, {selected} the selected ones.", all = all, selected = selected)
    }
}

/// The tracks a pick reaches by the keys held, and whether its inputs count up over them.
fn route_reach(m: egui::Modifiers) -> (Reach, bool) {
    if COUNT_UP.with(SELECTED_TRACKS).held(m) {
        (Reach::Selected, true)
    } else if COUNT_UP.with(ALL_TRACKS).held(m) {
        (Reach::All, true)
    } else {
        (track_reach(m), false)
    }
}

/// Sets the clicked track's input or output to `value`, or that of more tracks by the keys held
/// ([`route_reach`]), as one command and so one undo step. After reaching for more tracks the
/// status line says how many were set, which inputs they got when counting up or that this pick
/// has none to count, and how many were left out. `hardware` says the pick is a hardware input: a bus
/// may have the name of one, and `create_bus` that it is a bus: an output path may have its name.
fn assign_route(app: &mut SoundApp, ui: &Ui, id: TrackId, input: bool, value: &str, hardware: bool, create_bus: bool) {
    let (key, cmd) = if input { ("input", "track.input") } else { ("output", "track.output") };
    let (reach, count_up) = route_reach(ui.input(|i| i.modifiers));
    // Only a hardware input has a next one: a bus or "none" goes to every track alike.
    let asked = count_up;
    let count_up = asked && hardware;
    if reach == Reach::One {
        if let Err(e) = app.run(cmd, json!({"track": id.0, key: value, "hardware": hardware, "create_bus": create_bus})) {
            app.ui.status = crate::localization::error_text(&e);
        }
        return;
    }
    let reached = route_targets(app.engine.session(), id, reach, Pick::of(input, value, hardware), value, count_up);
    let ids: Vec<u64> = reached.tracks.iter().map(|t| t.0).collect();
    let mut params = json!({"tracks": ids, key: value, "hardware": hardware, "create_bus": create_bus});
    if count_up {
        params["cascade"] = json!(true);
    }
    match app.run(cmd, params) {
        Ok(_) => {
            let ends = if count_up { counted_inputs(app.engine.session(), &reached.tracks) } else { None };
            app.ui.status = route_summary(input, &reached, ends);
            if asked && !count_up {
                app.ui.status = crate::localized_format!("{head}; only hardware inputs count up", head = app.ui.status);
            }
            app.ui.announcement = app.ui.status.clone();
            app.ui.announcements += 1;
        }
        Err(e) => app.ui.status = crate::localization::error_text(&e),
    }
}

/// Routes the clicked track's output into the track `destination` through a bus, or that of more tracks by the keys
/// held, as [`assign_route`] does for a bus.
fn assign_to_track(app: &mut SoundApp, ui: &Ui, id: TrackId, destination: TrackId) {
    let reach = route_reach(ui.input(|i| i.modifiers)).0;
    let reached = track_targets(app.engine.session(), id, reach, destination);
    let ids: Vec<u64> = reached.tracks.iter().map(|t| t.0).collect();
    match app.run("track.route_to_track", json!({"tracks": ids, "destination": destination.0})) {
        Ok(_) if reach == Reach::One => {}
        Ok(_) => {
            app.ui.status = route_summary(false, &reached, None);
            app.ui.announcement = app.ui.status.clone();
            app.ui.announcements += 1;
        }
        Err(e) => app.ui.status = crate::localization::error_text(&e),
    }
}

/// The tracks whose outputs a pick of the track `destination` reaches: those a bus would go to, but for the tracks it
/// already feeds, and itself.
fn track_targets(s: &Session, clicked: TrackId, reach: Reach, destination: TrackId) -> Reached {
    let looped = s.tracks.iter().map(|t| t.id).filter(|t| soundcraft_engine::cmd::route_to_track_refusal(s, *t, destination).is_some());
    targets(s, clicked, reach, Pick::Output, false, &looped.collect())
}

/// What was picked in a route menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    HardwareInput,
    BusInput,
    NoInput,
    Output,
}

impl Pick {
    /// The pick of `value`; `hardware` as in [`assign_route`].
    fn of(input: bool, value: &str, hardware: bool) -> Self {
        match (input, hardware) {
            (false, _) => Self::Output,
            (true, true) => Self::HardwareInput,
            (true, false) if value.eq_ignore_ascii_case("none") => Self::NoInput,
            (true, false) => Self::BusInput,
        }
    }
}

/// The inputs the first and last of `tracks` have, when there are two or more.
fn counted_inputs(s: &Session, tracks: &[TrackId]) -> Option<(String, String)> {
    let name = |id: &TrackId| match &s.track(*id)?.mixer.input {
        Route::Hardware(name) => Some(name.clone()),
        _ => None,
    };
    match tracks {
        [first, .., last] => Some((name(first)?, name(last)?)),
        _ => None,
    }
}

/// The tracks a pick goes to, and how many it left out.
#[derive(Debug, Default, PartialEq, Eq)]
struct Reached {
    tracks: Vec<TrackId>,
    /// Left out because the bus picked would feed back into them.
    loops: usize,
    /// Selected tracks left out because their kind doesn't play the pick.
    unfit: usize,
    /// Selected tracks above the clicked one, which counting up leaves alone.
    above: usize,
    /// Tracks out of view (hidden, or in a closed folder), which take no number when inputs count up.
    out_of_view: usize,
}

/// The tracks a pick reaches. The clicked track always takes the pick and comes first, as a new bus
/// takes the format of the first track; the others follow in session order:
/// - a hardware input goes to audio tracks and selected aux tracks. A pick for all tracks
///   leaves aux returns on their buses. A bus input goes to audio and aux tracks;
///   "none" goes to both. An output also goes to instrument tracks, MIDI tracks that play an instrument
///   and routing folders. A folder's input stays: it is the bus its members play into, and another
///   would silence them;
/// - a bus skips the tracks it would feed back into, directly or through other tracks;
/// - inputs counting up go on from the clicked track to the tracks below it that take the pick; those above keep theirs,
///   and so do those out of view, so that the next track in view gets the next input.
fn route_targets(s: &Session, clicked: TrackId, reach: Reach, pick: Pick, value: &str, count_up: bool) -> Reached {
    let bus = s.bus_by_name(value).filter(|_| pick != Pick::HardwareInput);
    let looped = bus.map(|b| tracks_in_loop(s, b.id, pick != Pick::Output)).unwrap_or_default();
    targets(s, clicked, reach, pick, count_up, &looped)
}

/// [`route_targets`], given the tracks the pick would feed back into.
fn targets(s: &Session, clicked: TrackId, reach: Reach, pick: Pick, count_up: bool, looped: &HashSet<TrackId>) -> Reached {
    let input = pick != Pick::Output;
    let mut reached = Reached { tracks: vec![clicked], ..Reached::default() };
    if reach == Reach::One {
        return reached;
    }
    let from = if count_up { s.tracks.iter().position(|t| t.id == clicked).unwrap_or(0) } else { 0 };
    if reach == Reach::Selected {
        reached.above = s.tracks.iter().take(from).filter(|t| s.edit.selected_tracks.contains(&t.id)).count();
    }
    for t in s.tracks.iter().skip(from) {
        if t.id == clicked || (reach != Reach::All && !s.edit.selected_tracks.contains(&t.id)) {
            continue;
        }
        let takes = match t.kind {
            TrackKind::Audio => true,
            TrackKind::Aux => pick != Pick::HardwareInput || reach == Reach::Selected,
            TrackKind::Instrument | TrackKind::Folder => !input,
            TrackKind::Midi => !input && t.instrument.is_some(),
            TrackKind::Master | TrackKind::Vca | TrackKind::Video | TrackKind::BasicFolder => false,
        };
        if !takes {
            reached.unfit += usize::from(reach == Reach::Selected);
        } else if count_up && !s.track_shown(t) {
            reached.out_of_view += 1;
        } else if looped.contains(&t.id) {
            reached.loops += 1;
        } else {
            reached.tracks.push(t.id);
        }
    }
    reached
}

/// The tracks that would close a loop through `bus`: for an output, those that play what the bus
/// carries, directly or through audio tracks, aux tracks and folders; for an input, those that feed it.
fn tracks_in_loop(s: &Session, bus: BusId, input: bool) -> HashSet<TrackId> {
    fn writes(t: &Track) -> impl Iterator<Item = BusId> + '_ {
        let sends = t.mixer.sends.iter().flatten().map(|send| &send.target);
        std::iter::once(&t.mixer.output).chain(sends).filter_map(|r| if let Route::Bus(b) = r { Some(*b) } else { None })
    }
    // An audio track can start monitoring its input at any time.
    let reads = |t: &Track| match t.mixer.input {
        Route::Bus(b) if soundcraft_mix::can_play_bus(t) => Some(b),
        _ => None,
    };
    let (mut found, mut seen, mut next) = (HashSet::new(), HashSet::from([bus]), vec![bus]);
    while let Some(b) = next.pop() {
        for t in &s.tracks {
            let joined = if input { writes(t).any(|w| w == b) } else { reads(t) == Some(b) };
            if joined && found.insert(t.id) {
                let onward: Vec<BusId> = if input { reads(t).into_iter().collect() } else { writes(t).collect() };
                next.extend(onward.into_iter().filter(|b| seen.insert(*b)));
            }
        }
    }
    found
}

/// "Set the input of 5 tracks: In 1 to In 5; 1 skipped: the bus would feed back into itself".
fn route_summary(input: bool, reached: &Reached, counted: Option<(String, String)>) -> String {
    let mut line = match (input, reached.tracks.len()) {
        (true, 1) => crate::localization::text("Set the input of 1 track").to_string(),
        (true, n) => crate::localized_format!("Set the input of {n} tracks", n = n),
        (false, 1) => crate::localization::text("Set the output of 1 track").to_string(),
        (false, n) => crate::localized_format!("Set the output of {n} tracks", n = n),
    };
    if let Some((first, last)) = counted {
        line = crate::localized_format!("{head}: {first} to {last}", head = line, first = first, last = last);
    }
    let unfit = if input { "these tracks can't play that input" } else { "these tracks have no such output" };
    for (n, why) in [
        (reached.loops, "the bus would feed back into itself"),
        (reached.unfit, unfit),
        (reached.above, "above the clicked track"),
        (reached.out_of_view, "hidden or in a closed folder"),
    ] {
        if n > 0 {
            line = crate::localized_format!("{head}; {n} skipped: {why}", head = line, n = n, why = crate::localization::text(why));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::{input_name, route_details, route_menu};
    use crate::{Services, SoundApp};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use serde_json::json;

    /// A MIDI input device the track listens to stays in the menu while it is unplugged, marked
    /// with the label the catalogs translate.
    #[test]
    fn an_unplugged_midi_input_device_is_marked_in_the_users_language() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"kind": "midi", "name": "M"})).unwrap();
        engine.execute("track.input", &json!({"track": "M", "input": "MIDI:*:Gone"})).unwrap();
        let id = engine.session().tracks[0].id;
        let app = SoundApp::new(engine, None, Services::default());
        let mut h = Harness::builder().with_size(egui::vec2(360.0, 900.0)).build_ui_state(
            move |ui, app: &mut SoundApp| {
                let _language = crate::localization::enter(crate::localization::Language::PortugueseBrazil);
                super::midi_input_menu(app, ui, id);
            },
            app,
        );
        h.run();
        assert!(h.query_by_label("Gone (não conectado)").is_some(), "the unplugged device is marked in pt-BR");
    }

    #[test]
    fn stereo_track_defaults_to_a_stereo_input_pair() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"format": "stereo"})).unwrap();
        let track = &app.engine.session().tracks[0];

        assert_eq!(input_name(&app, track), "In 1-2");
    }

    /// A route to an output path the session does not have (a deleted path in an older session,
    /// or an imported track's) shows as unavailable, as an input route does.
    #[test]
    fn an_output_route_to_a_missing_path_shows_unavailable() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
        let app = SoundApp::new(engine, None, Services::default());
        assert_eq!(super::output_name(&app, &soundcraft_model::Route::Hardware("Phones".into())), "Phones");
        assert_eq!(super::output_name(&app, &soundcraft_model::Route::Hardware("Gone".into())), "Gone (Unavailable)");
        assert_eq!(super::output_name(&app, &soundcraft_model::Route::Main), "Out 1-2");
    }

    /// A Mix strip names its output path as the output menu does and says when the session does not have it, also next
    /// to the port its MIDI goes to.
    #[test]
    fn a_strip_says_that_its_output_path_is_unavailable() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
        for kind in ["audio", "instrument"] {
            engine.execute("track.new", &json!({"kind": kind, "name": kind, "format": "stereo"})).unwrap();
            engine.execute("track.output", &json!({"tracks": [kind], "output": "Phones"})).unwrap();
        }
        engine.execute("track.midi_output", &json!({"tracks": ["instrument"], "output": "MIDI:2:Synth"})).unwrap();
        let mut app = SoundApp::new(engine, None, Services::default());
        let shown = |app: &SoundApp| app.engine.session().tracks.iter().map(|t| super::strip_output(app, t, false).text).collect::<Vec<_>>();
        let before = shown(&app);
        assert!(before.iter().all(|text| text.starts_with("Phones") && !text.contains("Unavailable")), "{before:?}");
        app.engine.session_mut().outputs.retain(|path| path.name != "Phones");
        let gone = shown(&app);
        assert!(gone.iter().all(|text| text.starts_with("Phones (Unavailable)")), "{gone:?}");
        assert!(gone[1].contains("Synth"), "{gone:?}");
        // The selector is framed for the output path it shows. A MIDI track with no instrument shows only its port.
        app.run("track.new", json!({"kind": "midi", "name": "Keys"})).unwrap();
        let keys = app.engine.session().tracks[2].id;
        app.engine.session_mut().track_mut(keys).unwrap().mixer.output = soundcraft_model::Route::Hardware("Phones".into());
        app.run("track.midi_output", json!({"tracks": ["Keys"], "output": "MIDI:3:Synth"})).unwrap();
        let framed: Vec<_> = app.engine.session().tracks.iter().map(|t| super::strip_output(&app, t, false).audio_missing).collect();
        assert_eq!(framed, [true, true, false]);
    }

    /// A headphone mix on an output the device in use doesn't have is made, and the status line and the result say that
    /// it isn't heard for now.
    #[test]
    fn a_headphone_mix_says_when_its_output_is_not_there() {
        for (channels, there) in [(2, false), (4, true), (0, true)] {
            let mut engine = soundcraft_engine::Engine::default();
            engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
            engine.execute("setup.io", &json!({"action": "create_output", "name": "Singer", "first_channel": 2})).unwrap();
            let mut app = SoundApp::new(engine, None, Services::default());
            let mut player = soundcraft_playback::Player::new(app.engine.session_arc());
            player.device_channels = channels;
            player.main_device_channels = channels;
            app.player = Some(player);

            let made = app.run("mix.headphone_mix", json!({"tracks": ["Vox"], "output": "Singer"})).unwrap();
            assert_eq!((made["sends"].as_array().unwrap().len(), &made["available"]), (1, &json!(there)), "{channels} channels");
            assert_eq!(app.ui.status.contains("Singer isn't available right now"), !there, "{}", app.ui.status);
        }
    }

    /// The output selector lists the paths I/O Setup holds and no others:
    /// an interface pair with no path is not offered, and once I/O Setup has its path, it is
    /// listed and chosen by its name.
    #[test]
    fn the_output_selector_lists_only_the_output_paths_in_io_setup() {
        let _palette = crate::theme::lock_test_palette();
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"format": "mono"})).unwrap();
        engine.execute("setup.io", &json!({"action": "create_output", "name": "Cue", "first_channel": 4})).unwrap();
        let id = engine.session().tracks[0].id;
        let app = SoundApp::new(engine, None, Services::default());
        let mut h = Harness::builder().with_size(egui::vec2(360.0, 900.0)).with_max_steps(32).build_ui_state(
            move |ui, app: &mut SoundApp| {
                let button = ui.button("Choose output");
                egui::Popup::menu(&button)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| route_menu(app, ui, id, false, 30, &[]));
            },
            app,
        );
        h.run();
        h.get_by_label("Choose output").click();
        h.run();
        h.get_by_label("Output").click();
        h.run();
        for listed in ["Out 1-2", "Cue"] {
            assert!(h.query_by_label(listed).is_some(), "{listed} is listed");
        }
        for missing in ["Out 3-4", "Out 9-10", "Out 29-30"] {
            assert!(h.query_by_label(missing).is_none(), "{missing} has no path and is not listed");
        }
        for (name, first) in [("Out 3-4", 2), ("Out 9-10", 8)] {
            h.state_mut().run("setup.io", json!({"action": "create_output", "name": name, "first_channel": first})).unwrap();
        }
        h.run();
        for listed in ["Out 1-2", "Out 3-4", "Cue", "Out 9-10"] {
            assert!(h.query_by_label(listed).is_some(), "{listed} is listed");
        }
        assert!(h.query_by_label("Out 7-8").is_none(), "a pair with no path is still not listed");
        h.get_by_role(egui::accesskit::Role::TextInput).click();
        h.run();
        h.event(egui::Event::Text("9-10".into()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        let session = h.state().engine.session();
        assert_eq!(session.tracks[0].mixer.output, soundcraft_model::Route::Hardware("Out 9-10".into()));
        assert!(session.busses.is_empty());
    }

    /// An input pair another track records any of, and an output path another track plays through, say so.
    #[test]
    fn taken_input_pairs_and_output_paths_say_that_another_track_uses_them() {
        let _palette = crate::theme::lock_test_palette();
        for (input, open, taken, free) in [(true, "In 1-2", "In 2-3", "In 5-6"), (false, "Output", "Cue", "Spare")] {
            let mut engine = soundcraft_engine::Engine::default();
            for name in ["Cue", "Spare"] {
                engine.execute("setup.io", &json!({"action": "create_output", "name": name, "first_channel": 4})).unwrap();
            }
            engine.execute("track.new", &json!({"format": "stereo"})).unwrap();
            engine.execute("track.new", &json!({"format": "mono"})).unwrap();
            let (id, other) = (engine.session().tracks[0].id, engine.session().tracks[1].id);
            engine.execute("track.input", &json!({"track": other.0, "input": "In 3", "hardware": true})).unwrap();
            engine.execute("track.output", &json!({"track": other.0, "output": "cue"})).unwrap();
            let app = SoundApp::new(engine, None, Services::default());
            let mut h = Harness::builder().with_size(egui::vec2(360.0, 900.0)).with_max_steps(32).build_ui_state(
                move |ui, app: &mut SoundApp| {
                    let button = ui.button("Choose path");
                    egui::Popup::menu(&button)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| route_menu(app, ui, id, input, 8, &[]));
                },
                app,
            );
            crate::fonts::install(&h.ctx, false);
            h.run();
            h.get_by_label("Choose path").click();
            h.run();
            if !input {
                h.get_by_label(open).click();
                h.run();
            }
            let described = |label: &str| h.get_by_label(label).accesskit_node().description().is_some();
            assert!(described(taken), "{taken}");
            assert!(!described(free), "{free}");
        }
    }

    /// The input menu offers what the track records from: on a device with fewer inputs than the track has channels
    /// too, and an input an older session stored by its first number alone isn't called unavailable.
    #[test]
    fn a_stereo_tracks_input_menu_offers_the_input_it_records() {
        let _palette = crate::theme::lock_test_palette();
        for (input, channels, take, offered) in
            [("In 1-2", 1, Some([0, 0]), "In 1-2"), ("none", 1, None, "In 1-2"), ("In 3", 8, Some([2, 3]), "In 3-4")]
        {
            let mut engine = soundcraft_engine::Engine::default();
            engine.execute("track.new", &json!({"format": "stereo"})).unwrap();
            let id = engine.session().tracks[0].id;
            engine.execute("track.input", &json!({"tracks": [id.0], "input": input})).unwrap();
            engine.execute("mix.record_arm", &json!({"tracks": [id.0], "value": true})).unwrap();
            if let Some(take) = take {
                let plan = soundcraft_engine::io::plan_takes(&engine, std::path::Path::new("unused"), channels).unwrap();
                assert_eq!(plan[0].1, soundcraft_engine::io::TakePlan::Input(take.to_vec()), "{input} records on {channels} inputs");
            }
            let app = SoundApp::new(engine, None, Services::default());
            let mut h = Harness::builder().with_size(egui::vec2(360.0, 900.0)).with_max_steps(32).build_ui_state(
                move |ui, app: &mut SoundApp| {
                    let button = ui.button("Choose input");
                    egui::Popup::menu(&button).show(|ui| route_menu(app, ui, id, true, channels, &[]));
                },
                app,
            );
            h.run();
            h.get_by_label("Choose input").click();
            h.run();
            assert!(h.query_by_label_contains("(Unavailable)").is_none(), "{input} works on {channels} inputs");
            h.get_by_label(offered).click();
            h.run();
            assert_eq!(h.state().engine.session().tracks[0].mixer.input, soundcraft_model::Route::Hardware(offered.into()));
        }
    }

    /// While the interface's inputs aren't known, a track wider than the usual eight is offered its first path, as it
    /// gets by itself, and nothing calls that unavailable.
    #[test]
    fn a_wide_track_is_offered_its_first_inputs_while_their_number_is_not_known() {
        let _palette = crate::theme::lock_test_palette();
        for (channels, offered) in [(0, true), (8, false)] {
            let mut engine = soundcraft_engine::Engine::default();
            engine.execute("track.new", &json!({"format": "7.1.4"})).unwrap();
            let id = engine.session().tracks[0].id;
            let app = SoundApp::new(engine, None, Services::default());
            let mut h = Harness::builder().with_size(egui::vec2(360.0, 900.0)).with_max_steps(32).build_ui_state(
                move |ui, app: &mut SoundApp| {
                    let button = ui.button("Choose input");
                    egui::Popup::menu(&button).show(|ui| route_menu(app, ui, id, true, channels, &[]));
                },
                app,
            );
            h.run();
            h.get_by_label("Choose input").click();
            h.run();
            assert_eq!(h.query_by_label("In 1-12").is_some(), offered, "{channels} inputs");
            assert_eq!(h.query_by_label("In 1-12 (Unavailable)").is_some(), !offered, "{channels} inputs");
        }
    }

    /// Record refuses a track that is wider than the interface, so the menu doesn't offer it inputs that aren't there:
    /// the one it has is called unavailable.
    #[test]
    fn a_track_wider_than_the_interface_is_not_offered_inputs_it_lacks() {
        let _palette = crate::theme::lock_test_palette();
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"format": "5.1"})).unwrap();
        let id = engine.session().tracks[0].id;
        engine.execute("mix.record_arm", &json!({"tracks": [id.0], "value": true})).unwrap();
        assert!(soundcraft_engine::io::plan_takes(&engine, std::path::Path::new("unused"), 2).is_err());
        let app = SoundApp::new(engine, None, Services::default());
        let mut h = Harness::builder().with_size(egui::vec2(360.0, 900.0)).with_max_steps(32).build_ui_state(
            move |ui, app: &mut SoundApp| {
                let button = ui.button("Choose input");
                egui::Popup::menu(&button).show(|ui| route_menu(app, ui, id, true, 2, &[]));
            },
            app,
        );
        h.run();
        h.get_by_label("Choose input").click();
        h.run();
        assert!(h.query_by_label("In 1-6").is_none());
        assert!(h.query_by_label("In 1-6 (Unavailable)").is_some());
    }

    /// An app with a device of `channels` outputs and as many inputs.
    fn app_on(engine: soundcraft_engine::Engine, channels: u16) -> SoundApp {
        let mut player = soundcraft_playback::Player::new(engine.session_arc());
        (player.device_channels, player.main_device_channels) = (channels, channels);
        let mut app = SoundApp::new(engine, Some(player), Services::default());
        app.input_width.know(usize::from(channels));
        app.engine.device_inputs = Some(usize::from(channels));
        app
    }

    /// The output and send menus leave out the paths the interface has no channels for. The main path stays, and so does
    /// the one in use, said to be missing.
    #[test]
    fn output_menus_offer_only_the_paths_the_interface_has() {
        use soundcraft_model::Route;
        let mut engine = soundcraft_engine::Engine::default();
        for (name, first) in [("Phones", 2), ("Outboard", 4)] {
            engine.execute("setup.io", &json!({"action": "create_output", "name": name, "first_channel": first})).unwrap();
        }
        let outboard = Route::Hardware("Outboard".into());
        let labels = |app: &SoundApp, current: Option<&Route>| -> Vec<String> {
            super::output_path_choices(app, current).into_iter().map(|(label, _)| label).collect()
        };
        let mut app = app_on(engine, 4);
        assert_eq!(labels(&app, None), ["Out 1-2", "Phones"]);
        assert_eq!(labels(&app, Some(&outboard)), ["Out 1-2", "Phones", "Outboard (Unavailable)"]);
        app.player.as_mut().unwrap().device_channels = 0;
        assert_eq!(labels(&app, None), ["Out 1-2", "Phones", "Outboard"], "nothing is known to be missing with no device open");
    }

    /// A song set to an input this interface lacks keeps it, and the track says so. It is told apart only by what
    /// recording it would do.
    #[test]
    fn a_track_says_when_the_interface_lacks_its_input() {
        for (format, input, channels, missing) in [
            ("mono", "In 3", 2, true),
            ("mono", "In 2", 2, false),
            ("stereo", "In 2-3", 2, true),
            ("stereo", "In 1-2", 1, false),
            ("mono", "none", 1, false),
        ] {
            let mut engine = soundcraft_engine::Engine::default();
            engine.execute("track.new", &json!({"format": format})).unwrap();
            let id = engine.session().tracks[0].id.0;
            engine.execute("track.input", &json!({"tracks": [id], "input": input})).unwrap();
            engine.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
            let refused = soundcraft_engine::io::plan_takes(&engine, std::path::Path::new("unused"), channels).is_err();
            let app = app_on(engine, channels as u16);
            let shown = input_name(&app, &app.engine.session().tracks[0]);
            assert_eq!((shown.ends_with("(Unavailable)"), refused), (missing, missing), "{format} {input} on {channels}: {shown}");
        }
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"format": "5.1"})).unwrap();
        engine.session_mut().tracks[0].mixer.input = soundcraft_model::Route::Bus(soundcraft_model::BusId(7));
        let app = app_on(engine, 2);
        assert_eq!(input_name(&app, &app.engine.session().tracks[0]), "bus?", "a bus is never a missing input");

        // An aux plays its input all the time, and is silent on one that isn't there.
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"kind": "aux", "format": "mono"})).unwrap();
        engine.session_mut().tracks[0].mixer.input = soundcraft_model::Route::Hardware("In 3".into());
        for (channels, missing) in [(2, true), (4, false)] {
            let app = app_on(soundcraft_engine::Engine::new(engine.session().clone()), channels);
            let shown = input_name(&app, &app.engine.session().tracks[0]);
            assert_eq!(shown.ends_with("(Unavailable)"), missing, "aux on {channels}: {shown}");
        }
    }

    /// The keyboard focus on an input or output that isn't there shows on top of its orange frame, not under it, in both
    /// windows and themes, and leaves some of the frame to see.
    #[test]
    fn the_focus_outline_is_painted_over_the_frame_of_a_missing_input_or_output() {
        use crate::{MainWindow, theme::ThemeMode};
        let _palette = crate::theme::lock_test_palette();
        for (window, light) in [(MainWindow::Mix, true), (MainWindow::Mix, false), (MainWindow::Edit, true), (MainWindow::Edit, false)] {
            let mut engine = soundcraft_engine::Engine::default();
            engine.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
            engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
            engine.execute("track.input", &json!({"track": "Vox", "input": "In 3"})).unwrap();
            engine.execute("track.output", &json!({"track": "Vox", "output": "Phones"})).unwrap();
            let mut app = app_on(engine, 2);
            app.ui.window = window;
            app.ui.theme = if light { ThemeMode::Light } else { ThemeMode::Dark };
            app.run("view.edit_io", json!({"value": true})).unwrap();
            let mut h =
                Harness::builder().with_size(egui::vec2(1200.0, 900.0)).with_context_setup(crate::framework::install_headless).build_ui_state(
                    |ui, app: &mut SoundApp| {
                        app.logic(ui.ctx());
                        app.ui(ui);
                    },
                    app,
                );
            h.run_steps(4);
            assert_eq!(crate::theme::is_light(), light);
            for selector in ["Input for Vox", "Output for Vox"] {
                let at = format!("{selector}, {window:?} window, light: {light}");
                h.get_by_label(selector).focus();
                h.run_steps(3);
                let node = h.get_by_label(selector);
                assert!(node.is_focused(), "{at}");
                let control = node.rect().expand(0.5);
                let t = crate::theme::Tokens::current();
                let [outer, inner] = crate::widgets::focus_ring_colors(&t);
                // The last outline of this colour painted inside the selector, in painting order.
                let last = |colour: egui::Color32| {
                    h.output().shapes.iter().enumerate().rev().find_map(|(order, c)| match &c.shape {
                        egui::Shape::Rect(r) if r.stroke.color == colour && r.stroke.width > 0.0 && control.contains_rect(r.rect) => {
                            Some((order, r.rect.shrink(r.stroke.width)))
                        }
                        _ => None,
                    })
                };
                let (frame, outer, inner) = (last(t.mute).expect(&at), last(outer).expect(&at), last(inner).expect(&at));
                assert!(frame.0 < outer.0 && frame.0 < inner.0, "{at}: the frame is painted over the outline");
                assert!(inner.1.contains_rect(frame.1) && inner.1 != frame.1, "{at}: the outline leaves none of the frame");
            }
        }
    }

    #[test]
    fn wide_projects_can_scroll_to_and_assign_high_input_and_output_paths() {
        let _palette = crate::theme::lock_test_palette();
        for ports in [32, 64] {
            let mut engine = soundcraft_engine::Engine::default();
            engine.execute("track.new", &json!({"format": "mono"})).unwrap();
            for index in 0..ports {
                engine
                    .execute(
                        "setup.io",
                        &json!({
                            "action": "create_output", "name": format!("USB {:02}", index + 1), "first_channel": index, "format": "mono",
                        }),
                    )
                    .unwrap();
            }
            let id = engine.session().tracks.first().unwrap().id;
            let app = SoundApp::new(engine, None, Services::default());
            let mut ready = false;
            let mut h = Harness::builder().with_size(egui::vec2(360.0, 290.0)).with_max_steps(32).build_ui_state(
                move |ui, app: &mut SoundApp| {
                    if !ready {
                        crate::fonts::install(ui.ctx(), true);
                        crate::theme::apply(ui.ctx(), false);
                        ready = true;
                    }
                    for (label, input) in [("Choose input", true), ("Choose output", false)] {
                        let button = ui.button(label);
                        egui::Popup::menu(&button)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            // The named paths end the output list.
                            .show(|ui| route_menu(app, ui, id, input, if input { ports } else { 0 }, &[]));
                    }
                },
                app,
            );
            h.run();
            h.get_by_label("Choose input").click();
            h.run();
            h.event(egui::Event::Text("in 3".into()));
            h.run();
            assert!(h.query_by_label("In 4").is_none(), "only the matches are listed");
            h.key_press(egui::Key::Enter);
            h.run();
            assert_eq!(h.state().engine.session().tracks[0].mixer.input, soundcraft_model::Route::Hardware("In 3".into()));

            for (button, first, last, input) in
                [("Choose input", "In 1", format!("In {ports}"), true), ("Choose output", "USB 01", format!("USB {ports}"), false)]
            {
                h.get_by_label(button).click();
                h.run();
                if !input {
                    h.get_by_label("Output").click();
                    h.run();
                }
                assert!(h.query_by_label(&last).is_none_or(|node| node.rect().top() >= 290.0), "{last} is beyond the initial viewport");
                h.hover_at(h.get_by_label(first).rect().center());
                h.run();
                // One wheel event scrolls at most about a window's height, so the wheel turns until
                // the list stops moving: scrolled to its end (a few turns at most).
                for _ in 0..8 {
                    let before = h.query_by_label(&last).map(|node| node.rect().top());
                    h.event(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: egui::vec2(0.0, -100.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: egui::Modifiers::NONE,
                    });
                    h.run();
                    if h.query_by_label(&last).map(|node| node.rect().top()) == before {
                        break;
                    }
                }
                h.get_by_label(&last).click();
                h.run();
                let track = h.state().engine.session().track(id).unwrap();
                let actual = if input { &track.mixer.input } else { &track.mixer.output };
                assert_eq!(*actual, super::Route::Hardware(last));
            }
        }
    }

    #[test]
    fn the_interfaces_channel_names_find_a_path_that_keeps_its_numbered_route() {
        let _palette = crate::theme::lock_test_palette();
        // Named like a Fireface UFX: Analog 1-8, Mic (in) or Phones (out) 9-12, AES L/R, ADAT 1-16.
        let names = |middle: &str| -> Vec<String> {
            (1..=8)
                .map(|n| format!("Analog {n}"))
                .chain((9..=12).map(|n| format!("{middle} {n}")))
                .chain(["AES L".to_string(), "AES R".to_string()])
                .chain((1..=16).map(|n| format!("ADAT {n}")))
                .collect()
        };
        let (inputs, outputs) = (names("Mic"), names("Phones"));
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"format": "mono"})).unwrap();
        engine.execute("setup.io", &json!({"action": "create_output", "name": "Cue", "first_channel": 8, "format": "stereo"})).unwrap();
        // Outputs 17-18 have a path of their default name (as I/O Setup's Default makes it).
        engine.execute("setup.io", &json!({"action": "create_output", "name": "Out 17-18", "first_channel": 16, "format": "stereo"})).unwrap();
        // Six channels on outputs 11-16, across three groups.
        engine.execute("setup.io", &json!({"action": "create_output", "name": "Surround", "first_channel": 10, "format": "5.1"})).unwrap();
        assert_eq!(super::channel_span(&outputs, 10, 6).as_deref(), Some("Phones 11-12, AES L-R, ADAT 1-2"), "the groups between the ends too");
        let id = engine.session().tracks.first().unwrap().id;
        let app = SoundApp::new(engine, None, Services::default());
        let mut ready = false;
        let mut h = Harness::builder().with_size(egui::vec2(360.0, 400.0)).with_max_steps(32).build_ui_state(
            move |ui, app: &mut SoundApp| {
                if !ready {
                    crate::fonts::install(ui.ctx(), true);
                    crate::theme::apply(ui.ctx(), false);
                    ready = true;
                }
                for (label, input) in [("Choose input", true), ("Choose output", false)] {
                    let button = ui.button(label);
                    egui::Popup::menu(&button)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| route_menu(app, ui, id, input, inputs.len(), if input { &inputs } else { &outputs }));
                }
            },
            app,
        );
        let mut pick = |button: &str, typed: &str| {
            h.run();
            h.get_by_label(button).click();
            h.run();
            h.event(egui::Event::Text(typed.into()));
            h.run();
            h.key_press(egui::Key::Enter);
            h.run();
            h.state().engine.session().track(id).unwrap().mixer.clone()
        };
        // The first input named ADAT 1 is the 15th; the routes stay numbered and named as before.
        assert_eq!(pick("Choose input", "adat 1").input, super::Route::Hardware("In 15".into()));
        assert_eq!(pick("Choose output", "phones").output, super::Route::Hardware("Cue".into()), "the path on channels 9-10 is found by their name");
        // A path of a pair's default name is found by its channels' names too: outputs 17-18 are ADAT 3-4.
        assert_eq!(pick("Choose output", "adat 3").output, super::Route::Hardware("Out 17-18".into()));
        // So is a group inside a wide path, and the second channel of a pair.
        assert_eq!(pick("Choose output", "aes").output, super::Route::Hardware("Surround".into()));
        assert_eq!(pick("Choose output", "adat 4").output, super::Route::Hardware("Out 17-18".into()));
    }

    #[test]
    fn the_selector_keeps_the_path_name_and_its_tooltip_names_the_channels() {
        // Named like a Fireface UFX inputs: Analog 1-8, Mic 9-12, AES L/R, ADAT 1-16.
        let names: Vec<String> = (1..=8)
            .map(|n| format!("Analog {n}"))
            .chain((9..=12).map(|n| format!("Mic {n}")))
            .chain(["AES L".to_string(), "AES R".to_string()])
            .chain((1..=16).map(|n| format!("ADAT {n}")))
            .collect();
        let outputs: Vec<String> = names.iter().map(|n| n.replace("Mic", "Phones")).collect();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mono = app.run("track.new", json!({"format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
        let stereo = app.run("track.new", json!({"format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("setup.io", json!({"action": "create_output", "name": "Cue", "first_channel": 8, "format": "stereo"})).unwrap();
        app.run("track.input", json!({"track": mono, "input": "In 15"})).unwrap();
        app.run("track.input", json!({"track": stereo, "input": "In 8-9"})).unwrap();
        app.run("track.output", json!({"track": mono, "output": "Cue"})).unwrap();
        app.run("track.output", json!({"track": stereo, "output": "Bus 1", "create_bus": true})).unwrap();
        let fresh = app.run("track.new", json!({"format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap();
        let track = |id: u64| app.engine.session().track(super::TrackId(id)).unwrap().clone();
        let (mono, stereo, fresh) = (track(mono), track(stereo), track(fresh));

        assert_eq!(input_name(&app, &mono), "In 15", "the closed selector keeps the path name");
        assert_eq!(route_details(&app, &mono, true, &names).as_deref(), Some("In 15 (ADAT 1)"));
        assert_eq!(route_details(&app, &stereo, true, &names).as_deref(), Some("In 8-9 (Analog 8–Mic 9)"));
        assert_eq!(route_details(&app, &mono, false, &outputs).as_deref(), Some("Cue (Phones 9-10)"));
        assert_eq!(route_details(&app, &stereo, false, &outputs), None, "a bus has no channels of the device");
        assert_eq!(route_details(&app, &mono, true, &[]), None, "a device that names nothing leaves the tooltip as it was");
        assert_eq!(route_details(&app, &fresh, true, &names).as_deref(), Some("In 1-2 (Analog 1-2)"), "the default input pair");
        assert_eq!(route_details(&app, &fresh, false, &outputs).as_deref(), Some("Out 1-2 (Analog 1-2)"), "the main path");

        let mut none = fresh.clone();
        none.mixer.input = super::Route::None;
        assert_eq!(route_details(&app, &none, true, &names), None, "no input records no channel of the device");
        // An older session's spelling that recording doesn't read takes the first inputs.
        let mut saved = fresh.clone();
        saved.mixer.input = super::Route::Hardware("in 3-4".into());
        assert_eq!(route_details(&app, &saved, true, &names).as_deref(), Some("in 3-4 (Analog 1-2)"));
    }

    /// The main path's tooltip names the channels playback uses: from the first one when the path
    /// does not fit the device, one on a mono device, also in a session with no output paths.
    #[test]
    fn the_main_output_names_the_channels_playback_falls_back_to() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"format": "stereo"})).unwrap();
        app.engine.session_mut().outputs[0].first_channel = 2;
        let track = app.engine.session().tracks[0].clone();
        let names = ["Analog 1".to_string(), "Analog 2".to_string()];
        for (channels, shown) in [(2, "Out 1-2 (Analog 1-2)"), (1, "Out 1-2 (Analog 1)")] {
            let mut player = soundcraft_playback::Player::lost_for_tests(app.engine.session_arc(), "UFX", false);
            player.main_device_channels = channels;
            app.player = Some(player);
            assert_eq!(route_details(&app, &track, false, &names[..usize::from(channels)]).as_deref(), Some(shown));
        }
        app.engine.session_mut().outputs.clear();
        assert_eq!(route_details(&app, &track, false, &names[..1]).as_deref(), Some("Out 1-2 (Analog 1)"));
    }

    /// The Edit window and a Mix window of its own draw the selector of one track: the one without
    /// the pointer doesn't make the other ask the device again in every pass. It asks again after a
    /// pass it was not drawn in, and after the devices were replaced.
    #[test]
    fn a_hover_reads_the_input_names_once_until_they_may_have_changed() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"format": "mono"})).unwrap();
        let player = |app: &SoundApp| soundcraft_playback::Player::lost_for_tests(app.engine.session_arc(), "UFX", false);
        app.player = Some(player(&app));
        let track = app.engine.session().tracks[0].clone();
        let (reads, drawn) = (std::rc::Rc::new(std::cell::Cell::new(0)), std::rc::Rc::new(std::cell::Cell::new(true)));
        let (counted, shown) = (reads.clone(), drawn.clone());
        let mut h = Harness::builder().with_size(egui::vec2(360.0, 200.0)).build_ui_state(
            move |ui, app: &mut SoundApp| {
                for (window, top) in [("edit", 10.0), ("mix", 60.0)] {
                    let rect = egui::Rect::from_min_size(egui::pos2(10.0, top), egui::vec2(80.0, 20.0));
                    let child = ui.new_child(egui::UiBuilder::new().id_salt(window).max_rect(rect));
                    if shown.get() {
                        super::tooltip_reading(app, &child, rect, &track, true, "Input", |_, again| {
                            if again {
                                counted.set(counted.get() + 1);
                            }
                            false
                        });
                    }
                }
            },
            app,
        );
        h.hover_at(egui::pos2(20.0, 20.0));
        h.run_steps(4);
        assert_eq!(reads.get(), 1, "a resting pointer asks once");
        drawn.set(false);
        h.run_steps(2);
        drawn.set(true);
        h.run_steps(3);
        assert_eq!(reads.get(), 2, "asked again after it was not drawn");
        let replaced = player(h.state());
        h.state_mut().set_player(Some(replaced));
        h.run_steps(3);
        assert_eq!(reads.get(), 3, "asked again of the new devices");
    }

    /// An input device that never answers holds up neither a hover nor `ui.audio_device`: it is
    /// read on a thread of its own, and both say what is known meanwhile. Once a device answers,
    /// both show its names.
    #[test]
    fn a_stuck_input_holds_up_neither_a_hover_nor_the_audio_device_command() {
        use crate::app::InputDriver;
        let hovering = |layout: fn(&soundcraft_playback::AudioConfig) -> (usize, Vec<String>)| {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
            app.run("track.new", json!({"format": "mono"})).unwrap();
            app.player = Some(soundcraft_playback::Player::lost_for_tests(app.engine.session_arc(), "UFX", false));
            app.input_width.driver = InputDriver { layout, names_channels: |_| true };
            let track = app.engine.session().tracks[0].clone();
            let shown = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
            let tooltip = shown.clone();
            let mut h = Harness::builder().with_size(egui::vec2(360.0, 200.0)).build_ui_state(
                move |ui, app: &mut SoundApp| {
                    let rect = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(80.0, 20.0));
                    *tooltip.borrow_mut() = super::selector_tooltip(app, ui, rect, &track, true, "Input");
                },
                app,
            );
            h.hover_at(egui::pos2(20.0, 20.0));
            h.run_steps(3);
            (h, shown)
        };
        let names = |app: &mut SoundApp| app.run("ui.audio_device", json!({})).unwrap()["device"]["input_channel_names"].clone();

        let (mut stuck, shown) = hovering(|_| {
            loop {
                std::thread::park();
            }
        });
        assert!(stuck.state().input_width.reading(), "the hover asked for the input");
        assert_eq!(*shown.borrow(), "Input");
        assert_eq!(names(stuck.state_mut()), json!([]));

        let (mut answering, shown) = hovering(|_| (1, vec!["Mic 1".to_string()]));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while *shown.borrow() != "In 1 (Mic 1)" {
            assert!(std::time::Instant::now() < deadline, "the answer never arrived");
            std::thread::sleep(std::time::Duration::from_millis(5));
            answering.run_steps(1);
        }
        assert_eq!(names(answering.state_mut()), json!(["Mic 1"]));
    }
}

#[cfg(test)]
mod midi_input_tests {
    use super::*;

    #[test]
    fn a_midi_track_names_its_device_and_channel_on_the_input_selector() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let midi = app.run("track.new", json!({"name": "Synth", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        let audio = app.run("track.new", json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
        let shown = |app: &SoundApp, id: u64| input_name(app, app.engine.session().track(TrackId(id)).unwrap());
        assert_eq!(shown(&app, midi), "All MIDI", "a new MIDI track listens to every device and channel");
        for (input, text) in [
            ("MIDI:10:Drum Pad", "Drum Pad ch 10"),
            ("MIDI:*:Keys", "Keys"),
            ("MIDI:2:*", "All ch 2"),
            ("MIDI:16:*", "All ch 16"),
            ("none", "All MIDI"),
        ] {
            app.run("track.input", json!({"tracks": [midi], "input": input})).unwrap();
            assert_eq!(shown(&app, midi), text, "{input}");
        }
        assert_eq!(shown(&app, audio), "In 1", "an audio track still shows its audio input");
    }

    /// The MIDI Keyboard window is a device a track can listen to alone, with no hardware
    /// connected: connected while the window is open (#1752).
    #[test]
    fn the_midi_input_menu_offers_the_midi_keyboard_window() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        assert_eq!(midi_input_devices(&app, None), Vec::new(), "no MIDI system, no keyboard to play through it");
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), Vec::new()));
        let keyboard = crate::panels::windows::KEYBOARD_PORT.to_string();
        assert_eq!(midi_input_devices(&app, None), vec![(keyboard.clone(), false)]);
        app.ui.show_midi_keyboard = true;
        assert_eq!(midi_input_devices(&app, Some("Keys")), vec![(keyboard.clone(), true), ("Keys".to_string(), false)]);
        assert_eq!(midi_device_label(&app, &keyboard), "MIDI Keyboard", "shown by the window's name");
    }

    /// A device whose port is called exactly "MIDI Keyboard" and the MIDI Keyboard window are two
    /// entries of the MIDI input menu, each with its own state.
    #[test]
    fn a_device_called_midi_keyboard_is_listed_apart_from_the_window() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["MIDI Keyboard".to_string()]));
        let devices = midi_input_devices(&app, None);
        assert_eq!(devices.len(), 2, "{devices:?}");
        assert!(devices.contains(&("MIDI Keyboard".to_string(), true)), "the device, connected: {devices:?}");
        assert!(devices.iter().any(|(n, open)| n != "MIDI Keyboard" && !open), "the window, closed: {devices:?}");
        // The two read differently in the menu and on the selector.
        let shown: Vec<String> = devices.iter().map(|(n, _)| midi_device_label(&app, n)).collect();
        assert_eq!(shown, ["MIDI Keyboard", "MIDI Keyboard window"]);
        let id = app.run("track.new", json!({"name": "Synth", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        let selector = |app: &mut SoundApp, input: String| {
            app.run("track.input", json!({"tracks": [id], "input": input})).unwrap();
            input_name(app, app.engine.session().track(TrackId(id)).unwrap())
        };
        assert_eq!(selector(&mut app, "MIDI:*:MIDI Keyboard".into()), "MIDI Keyboard", "a saved route to the device stays the device");
        assert_eq!(selector(&mut app, format!("MIDI:2:{}", crate::panels::windows::KEYBOARD_PORT)), "MIDI Keyboard window ch 2");
    }

    /// With no hardware, the open MIDI Keyboard window is listed as connected, so the menu does
    /// not also say that no device was found; with the window closed it does.
    #[test]
    fn the_open_midi_keyboard_window_is_a_device_found() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        assert!(no_device_found(&midi_input_devices(&app, None)), "no MIDI system");
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), Vec::new()));
        assert!(no_device_found(&midi_input_devices(&app, None)), "the window is closed");
        app.ui.show_midi_keyboard = true;
        assert!(!no_device_found(&midi_input_devices(&app, None)), "the open window is listed as connected");
        app.ui.show_midi_keyboard = false;
        assert!(!no_device_found(&midi_input_devices(&app, Some("Keys"))), "an unplugged device the track listens to is listed");
    }
}

#[cfg(test)]
mod no_input_tests {
    use super::input_name;
    use crate::{Services, SoundApp};
    use serde_json::json;

    /// An audio or aux track set to no input says so (it showed "In 1", or "no output" on an aux).
    #[test]
    fn no_input_reads_no_input_on_the_selector() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"format": "mono"})).unwrap();
        app.run("track.new", json!({"kind": "aux"})).unwrap();
        app.run("track.input", json!({"tracks": [app.engine.session().tracks[0].id.0], "input": "none"})).unwrap();
        for track in &app.engine.session().tracks {
            assert_eq!(input_name(&app, track), "no input", "{}", track.name);
        }
    }
}

#[cfg(test)]
mod route_target_tests {
    use super::*;
    use egui::Modifiers;

    #[test]
    fn the_shared_keys_pick_the_tracks_and_the_command_key_counts_up() {
        let (alt, shift, cmd) = (Modifiers::ALT, Modifiers::SHIFT, Modifiers::COMMAND);
        assert_eq!(route_reach(alt), (Reach::All, false));
        assert_eq!(route_reach(alt | shift), (Reach::Selected, false));
        assert_eq!(route_reach(cmd | alt), (Reach::All, true));
        assert_eq!(route_reach(cmd | alt | shift), (Reach::Selected, true));
        for m in [Modifiers::NONE, shift, cmd, cmd | shift] {
            assert_eq!(route_reach(m), (Reach::One, false), "{m:?}");
        }
    }

    /// Vox, Gtr and Bass are audio tracks, Verb an aux fed by the bus "Send", Keys an instrument.
    fn app() -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        for (name, kind) in [("Vox", "audio"), ("Gtr", "audio"), ("Verb", "aux"), ("Keys", "instrument"), ("Bass", "audio")] {
            app.run("track.new", json!({"name": name, "kind": kind, "format": "mono"})).unwrap();
        }
        let verb = app.engine.session().track_by_name("Verb").unwrap().id.0;
        app.run("track.input", json!({"track": verb, "input": "Send", "create_bus": true})).unwrap();
        app
    }

    fn reached(app: &SoundApp, clicked: &str, reach: Reach, input: bool, value: &str, count_up: bool) -> (Vec<String>, Reached) {
        let s = app.engine.session();
        let id = s.track_by_name(clicked).unwrap().id;
        let hardware = input && value.starts_with("In ") && s.bus_by_name(value).is_none();
        let reached = route_targets(s, id, reach, Pick::of(input, value, hardware), value, count_up);
        (reached.tracks.iter().map(|t| s.track(*t).unwrap().name.clone()).collect(), reached)
    }

    fn set(app: &mut SoundApp, track: &str, key: &str, value: &str) {
        let id = app.engine.session().track_by_name(track).unwrap().id.0;
        app.run(&format!("track.{key}"), json!({"track": id, key: value, "create_bus": true})).unwrap();
    }

    fn add(app: &mut SoundApp, name: &str, kind: &str) {
        app.run("track.new", json!({"name": name, "kind": kind, "format": "mono"})).unwrap();
    }

    #[test]
    fn a_pick_for_all_tracks_goes_where_it_can_be_heard() {
        let mut app = app();
        add(&mut app, "Echo", "aux");
        let all = |app: &SoundApp, clicked, input, value| reached(app, clicked, Reach::All, input, value, false).0;
        assert_eq!(all(&app, "Gtr", true, "In 2"), ["Gtr", "Vox", "Bass"], "a pick for all tracks keeps the return's bus");
        assert_eq!(all(&app, "Echo", true, "Other"), ["Echo", "Vox", "Gtr", "Verb", "Bass"]);
        assert_eq!(all(&app, "Gtr", true, "none"), ["Gtr", "Vox", "Verb", "Bass", "Echo"]);
        assert_eq!(all(&app, "Gtr", false, "main"), ["Gtr", "Vox", "Verb", "Keys", "Bass", "Echo"]);
        // A bus may be named like a hardware input: the menu's row says which one was picked.
        set(&mut app, "Vox", "output", "Send");
        let bus = app.engine.session().bus_by_name("Send").unwrap().id;
        app.engine.session_mut().busses.iter_mut().find(|b| b.id == bus).unwrap().name = "In 3".into();
        assert_eq!(all(&app, "Echo", true, "In 3"), ["Echo", "Gtr", "Verb", "Bass"]);
        let id = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).unwrap().id;
        let (gtr, echo) = (id(&app, "Gtr"), id(&app, "Echo"));
        let pick = |app: &mut SoundApp, clicked: TrackId, modifiers: Modifiers, hardware: bool| {
            let raw = egui::RawInput { events: vec![egui::Event::ModifiersChanged(modifiers)], ..Default::default() };
            let ctx = egui::Context::default();
            crate::framework::install_headless(&ctx);
            ctx.run_ui(raw, |ui| assign_route(app, ui, clicked, true, "In 3", hardware, false)).textures_delta.clear();
        };
        let input = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).unwrap().mixer.input.clone();
        let hardware = |name: &str| Route::Hardware(name.to_string());
        pick(&mut app, gtr, Modifiers::ALT, true);
        assert_eq!(["Vox", "Gtr", "Bass"].map(|t| input(&app, t)), ["In 3"; 3].map(hardware));
        assert_eq!(input(&app, "Verb"), Route::Bus(bus), "an aux keeps its bus");
        pick(&mut app, gtr, Modifiers::ALT | Modifiers::COMMAND, true);
        assert_eq!(["Gtr", "Bass"].map(|t| input(&app, t)), ["In 3", "In 4"].map(hardware), "it counts up past the bus of that name");
        pick(&mut app, echo, Modifiers::ALT, false);
        assert_eq!(input(&app, "Echo"), Route::Bus(bus));
        assert_eq!(input(&app, "Gtr"), Route::Bus(bus));
        assert_eq!(input(&app, "Vox"), hardware("In 3"), "Vox feeds the bus");
    }

    #[test]
    fn a_bus_skips_the_tracks_it_would_feed_back_into() {
        let mut app = app();
        // Send -> Verb -> Late -> Echo, the last hop through a send.
        add(&mut app, "Echo", "aux");
        set(&mut app, "Verb", "output", "Late");
        set(&mut app, "Echo", "input", "Late");
        let (names, r) = reached(&app, "Gtr", Reach::All, false, "Send", false);
        assert_eq!((names, r.loops), (["Gtr", "Vox", "Keys", "Bass"].map(String::from).to_vec(), 2), "Verb and Echo play that bus");
        assert_eq!(route_summary(false, &r, None), "Set the output of 4 tracks; 2 skipped: the bus would feed back into itself");
        // The other way round: Verb feeds Late, so it can't also play it.
        let (names, r) = reached(&app, "Echo", Reach::All, true, "Late", false);
        assert_eq!((names, r.loops), (["Echo", "Vox", "Gtr", "Bass"].map(String::from).to_vec(), 1));
        // A send carries the bus on as an output does.
        set(&mut app, "Verb", "output", "main");
        assert_eq!(reached(&app, "Gtr", Reach::All, false, "Send", false).1.loops, 1);
        let verb = app.engine.session().track_by_name("Verb").unwrap().id.0;
        app.run("mix.send", json!({"track": verb, "slot": 0, "bus": "Late"})).unwrap();
        assert_eq!(reached(&app, "Gtr", Reach::All, false, "Send", false).1.loops, 2);
        // An audio track can carry the bus on even if it is not monitoring it yet.
        set(&mut app, "Verb", "input", "none");
        set(&mut app, "Bass", "input", "Send");
        set(&mut app, "Bass", "output", "Late");
        let (names, r) = reached(&app, "Gtr", Reach::All, false, "Send", false);
        assert_eq!((names, r.loops), (["Gtr", "Vox", "Verb", "Keys"].map(String::from).to_vec(), 2), "Bass and Echo");
    }

    #[test]
    fn a_midi_track_takes_an_output_once_it_plays_an_instrument() {
        let mut app = app();
        add(&mut app, "Lead", "midi");
        let all = |app: &SoundApp, input, value| reached(app, "Vox", Reach::All, input, value, false).0.contains(&"Lead".to_string());
        assert!(!all(&app, false, "main"), "it makes no sound of its own");
        let lead = app.engine.session().track_by_name("Lead").unwrap().id.0;
        app.run("mix.instrument", json!({"track": lead, "plugin": "subtractive_synth"})).unwrap();
        assert!(all(&app, false, "main"));
        assert!(!all(&app, true, "In 2"), "its input is a MIDI device");
    }

    /// Verb feeds Echo, so Verb can take the tracks and Echo can't be sent back into it.
    #[test]
    fn a_track_picked_as_the_output_takes_every_track_the_keys_reach() {
        let mut app = app();
        add(&mut app, "Echo", "aux");
        set(&mut app, "Verb", "output", "Late");
        set(&mut app, "Echo", "input", "Late");
        let id = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).unwrap().id;
        let (vox, bass, verb) = (id(&app, "Vox"), id(&app, "Bass"), id(&app, "Verb"));
        let output = |app: &SoundApp, t: TrackId| app.engine.session().track(t).unwrap().mixer.output.clone();
        let pick = |app: &mut SoundApp, modifiers: Modifiers| {
            let raw = egui::RawInput { events: vec![egui::Event::ModifiersChanged(modifiers)], ..Default::default() };
            let ctx = egui::Context::default();
            crate::framework::install_headless(&ctx);
            ctx.run_ui(raw, |ui| assign_to_track(app, ui, vox, verb)).textures_delta.clear();
        };
        app.engine.session_mut().edit.selected_tracks = vec![vox, bass, verb];
        let (main, steps) = (output(&app, bass), app.engine.undo_history().len());
        pick(&mut app, Modifiers::NONE);
        assert_eq!(output(&app, bass), main, "a plain click routes the clicked track alone");
        app.run("edit.undo", json!({})).unwrap();
        pick(&mut app, Modifiers::ALT | Modifiers::SHIFT);
        let bus = app.engine.session().track(verb).unwrap().mixer.input.clone();
        assert_eq!((output(&app, vox), output(&app, bass)), (bus.clone(), bus.clone()));
        assert_ne!(output(&app, id(&app, "Gtr")), bus, "Gtr isn't selected");
        assert_eq!(app.ui.status, "Set the output of 2 tracks; 1 skipped: the bus would feed back into itself");
        assert_eq!(app.engine.undo_history().len(), steps + 1);
        // All tracks: Echo hears Verb, so only one way round.
        assert_eq!(track_targets(app.engine.session(), vox, Reach::All, id(&app, "Echo")).loops, 1);
        assert_eq!(track_targets(app.engine.session(), vox, Reach::All, verb).loops, 2);
    }

    #[test]
    fn inputs_count_up_over_audio_tracks_from_the_clicked_one() {
        let app = app();
        assert_eq!(reached(&app, "Gtr", Reach::All, true, "In 3", true).0, ["Gtr", "Bass"], "Vox keeps its input");
        assert_eq!(
            reached(&app, "Verb", Reach::All, true, "In 3", true).0,
            ["Verb", "Bass"],
            "the clicked track takes the pick, whatever is below it"
        );
    }

    #[test]
    fn a_hardware_input_pick_reaches_another_selected_aux_but_leaves_other_returns_alone() {
        let mut app = app();
        add(&mut app, "Echo", "aux");
        add(&mut app, "Room", "aux");
        let ids = ["Verb", "Echo"].map(|n| app.engine.session().track_by_name(n).unwrap().id);
        app.engine.session_mut().edit.selected_tracks = ids.to_vec();
        let (names, r) = reached(&app, "Verb", Reach::Selected, true, "In 3", false);
        assert_eq!(names, ["Verb", "Echo"]);
        assert_eq!(r.unfit, 0);
        assert_eq!(reached(&app, "Verb", Reach::All, true, "In 3", false).0, ["Verb", "Vox", "Gtr", "Bass"]);
    }

    #[test]
    fn the_selected_tracks_include_the_clicked_one_and_say_which_were_left_out() {
        let mut app = app();
        let ids = ["Vox", "Keys"].map(|n| app.engine.session().track_by_name(n).unwrap().id);
        app.engine.session_mut().edit.selected_tracks = ids.to_vec();
        let (names, r) = reached(&app, "Bass", Reach::Selected, true, "In 1", false);
        assert_eq!((names, r.unfit), (["Bass", "Vox"].map(String::from).to_vec(), 1));
        assert_eq!(route_summary(true, &r, None), "Set the input of 2 tracks; 1 skipped: these tracks can't play that input");
        let (names, r) = reached(&app, "Bass", Reach::Selected, true, "In 1", true);
        assert_eq!((names, r.above + r.unfit), (vec!["Bass".to_string()], 2), "both selected tracks are accounted for");
        assert!(route_summary(true, &r, None).contains("skipped: above the clicked track"));
    }
}
