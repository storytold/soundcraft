//! The Convolution Reverb's display: a picture of the place, from an image file beside the response's file, or drawn from
//! its sound where there is none; or, with Advanced on, how long each pitch of the response rings, with a circle per
//! band to drag its Decay.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use craft_ui::primitives::textures::{
    LoadFailure, LoaderOptions, Priority, Revision, TextureBudget, TextureLoader, TextureState, TextureStoreOptions,
};
use egui::accesskit::{Action, ActionData};
use egui::{Align2, Color32, ColorImage, Key, Mesh, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};
use soundcraft_dsp::PluginInfo;
use soundcraft_dsp::plugins::convolution::MAX_IMPULSE_SECONDS;
use soundcraft_dsp::plugins::convolution::bands::{BANDS, LINES_PER_BAND, Ringing, analyse};
use soundcraft_model::Insert;

use super::convolution_panel::{BAND_CONTROLS, colors};
use super::plugins::{ParamAt, edit_param};
use super::{SoundApp, Tokens, Ui, bold, regular};
use crate::localization::text;
use crate::skin::Skin;
use crate::theme::is_light;

/// How far below its loudest a pitch is still drawn, in dB.
const DEPTH: f32 = 60.0;
/// How many points a line has across the plot.
const ACROSS: usize = 240;
/// A picture is made to fit this many pixels, and one of more than this many a side is not read.
const PICTURE: u32 = 1920;
const LARGEST: u32 = 16_384;
const PICTURE_KINDS: [&str; 3] = ["jpg", "jpeg", "png"];
/// A folder with more in it than this is not looked through for its one picture.
const MOST_FILES: usize = 5000;
/// How long the answer to where the picture is holds, in seconds.
const LOOK_AGAIN: f64 = 2.0;
/// For how long the display waits for the first answer before it draws the response's sound, in seconds.
const LOOK_FIRST: f64 = 0.3;
const MOST_PICTURES: usize = 2000;

/// What the reverb plays of its response.
pub(super) struct Heard {
    ringing: Option<Arc<Ringing>>,
    pub on: [bool; BANDS],
    /// Each band's Level in dB and its Decay as a share, as they are heard: 0 and 1 while the band is off.
    level: [f32; BANDS],
    share: [f32; BANDS],
    /// How much of the response Length lets through, 0 to 1.
    length: f32,
}

impl Heard {
    /// How long band `b` rings as it was recorded, in seconds.
    pub fn recorded(&self, b: usize) -> Option<f32> {
        self.ringing.as_ref()?.decay.get(b).copied().filter(|d| *d > 0.0)
    }

    /// How long band `b` rings now.
    pub fn now(&self, b: usize) -> Option<f32> {
        Some(self.recorded(b)? * self.share.get(b)?)
    }

    /// Where Length ends the response, in seconds; never, when it leaves all of it.
    pub fn until(&self) -> f32 {
        self.ringing.as_ref().filter(|_| self.length < 1.0).map_or(f32::MAX, |r| r.seconds * self.length)
    }
}

/// `seconds` as the window shows it.
pub(super) fn seconds_text(seconds: f32) -> String {
    if seconds < 0.995 { format!("{:.0} ms", seconds * 1000.0) } else { format!("{seconds:.1} s") }
}

/// What the reverb `ins` plays. The response is measured once and kept while a window shows it.
pub(super) fn heard(app: &SoundApp, ui: &Ui, info: &PluginInfo, ins: &Insert) -> Heard {
    let value = |id: &str| ins.params.get(id).copied().or_else(|| info.param(id).map(|p| p.default)).unwrap_or(0.0);
    let on = BAND_CONTROLS.each_ref().map(|b| value(b.on) >= 0.5);
    let of = |b: usize, id: &str, off: f32| if on.get(b) == Some(&true) { value(id) } else { off };
    let ringing = ins.sample.and_then(|id| app.engine.session().pool.get(id)).map(|audio| {
        let key = egui::Id::unique(("ringing", Arc::as_ptr(audio) as usize, audio.frames()));
        if let Some(known) = ui.data(|d| d.get_temp::<Arc<Ringing>>(key)) {
            return known;
        }
        let most = (MAX_IMPULSE_SECONDS * audio.buffer.sample_rate as f32) as usize;
        // The reverb plays the first two channels, and all four of a true-stereo response.
        let played = if audio.buffer.num_channels() == 4 { 4 } else { 2 };
        let channels: Vec<&[f32]> = audio.buffer.channels.iter().take(played).map(|c| c.get(..most).unwrap_or(c)).collect();
        let ringing = Arc::new(analyse(&channels, audio.buffer.sample_rate as f32));
        ui.data_mut(|d| d.insert_temp(key, Arc::clone(&ringing)));
        ringing
    });
    Heard {
        ringing,
        on,
        level: std::array::from_fn(|b| of(b, BAND_CONTROLS[b].level, 0.0)),
        share: std::array::from_fn(|b| of(b, BAND_CONTROLS[b].decay, 100.0) / 100.0),
        length: super::impulse_window::heard_share(ins),
    }
}

/// Shows the display `height` points high.
pub(super) fn display(
    app: &mut SoundApp,
    ui: &mut Ui,
    at: &ParamAt<'_>,
    info: &'static PluginInfo,
    (ins, heard): (&Insert, &Heard),
    height: f32,
    skin: Option<&Skin>,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    if let Some(skin) = skin {
        skin.frame(ui.painter(), rect);
    }
    let glass = rect.shrink(app.ui.plugin_skins.of(info.id).frame());
    let mut body = |ui: &mut Ui| {
        let t = Tokens::current();
        let edge = if skin.is_some() { Stroke::NONE } else { Stroke::new(1.0, t.border) };
        ui.painter().rect(glass, 4.0, t.slot_bg, edge, StrokeKind::Inside);
        if let Some(skin) = skin {
            skin.glare(&ui.painter_at(glass), glass, false);
        }
        let Some(ringing) = heard.ringing.clone() else {
            // A native window takes no drop (its Load button opens a file), so it does not offer one.
            if !app.native_plugins.has(ui.ctx().viewport_id()) {
                ui.painter().text(glass.center(), Align2::CENTER_CENTER, text("Drop an impulse response here"), regular(13.0), t.text);
            }
            return;
        };
        if app.ui.reverb_advanced {
            graph(app, ui, at, info, (heard, &ringing), glass, skin);
        } else {
            picture(app, ui, ins, (heard, &ringing), glass, skin);
        }
    };
    match skin {
        Some(skin) => {
            skin.display(|| body(ui));
            skin.glare(ui.painter(), glass, true);
        }
        None => body(ui),
    }
}

/// The time and pitch scales of a plot, and what the lines on them are.
struct Plot<'a> {
    area: Rect,
    seconds: f32,
    heard: &'a Heard,
    ringing: &'a Ringing,
}

impl Plot<'_> {
    fn x(&self, seconds: f32) -> f32 {
        self.area.left() + self.area.width() * seconds / self.seconds
    }

    /// How loud `line` is `seconds` in, from 0 at the drawing's depth to 1 at its loudest; as it was recorded, or as it
    /// is `heard`, where a raised one goes past 1.
    fn loud(&self, line: usize, seconds: f32, heard: bool) -> f32 {
        let Some(levels) = self.ringing.lines.get(line) else { return 0.0 };
        let at = seconds / self.ringing.step.max(1e-6);
        let level = |i: usize| levels.get(i).copied().unwrap_or(-2.0 * DEPTH);
        let i = at as usize;
        let mut db = egui::lerp(level(i)..=level(i + 1), at.fract()) - levels.iter().copied().fold(f32::MIN, f32::max);
        if heard {
            let b = line / LINES_PER_BAND;
            if seconds > self.heard.until() {
                return 0.0;
            }
            db += self.ringing.change_db(b, self.heard.level[b], self.heard.share[b], seconds);
        }
        (1.0 + db / DEPTH).clamp(0.0, 1.3)
    }
}

/// A round length of time that shows all of `heard`, and the step of its numbers.
fn scale(heard: &Heard) -> (f32, f32) {
    let longest = (0..BANDS).filter_map(|b| Some((heard.recorded(b)? * 1.2).max(heard.now(b)? * 1.05))).fold(0.05, f32::max);
    let step = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0].into_iter().find(|step| longest / step <= 9.0).unwrap_or(20.0);
    ((longest / step).ceil() * step, step)
}

/// How long each pitch rings: a ridge for each, low ones in front, and a circle for each band where it has died away.
fn graph(
    app: &mut SoundApp,
    ui: &mut Ui,
    at: &ParamAt<'_>,
    info: &'static PluginInfo,
    (heard, ringing): (&Heard, &Ringing),
    glass: Rect,
    skin: Option<&Skin>,
) {
    let t = Tokens::current();
    let painter = ui.painter_at(glass);
    let font = skin.map_or(regular(11.0), |skin| skin.font(regular(11.0)));
    let area = Rect::from_min_max(glass.min + vec2(62.0, 12.0), glass.max - vec2(30.0, 28.0));
    // The scale stands still under a drag.
    let held = ui.scope_id().with("reverb scale");
    let (seconds, step) = ui.data(|d| d.get_temp::<(f32, f32)>(held)).unwrap_or_else(|| scale(heard));
    let plot = Plot { area, seconds, heard, ringing };
    let grid = Stroke::new(1.0, t.text_dim.gamma_multiply(0.4));
    for i in 0..=(seconds / step).round() as u32 {
        let time = i as f32 * step;
        let x = painter.round_to_pixel_center(plot.x(time));
        painter.vline(x, area.top()..=area.bottom() + 4.0, grid);
        let number = if i == 0 {
            "0".to_owned()
        } else if seconds <= 1.0 {
            format!("{:.0} ms", time * 1000.0)
        } else {
            format!("{time} s")
        };
        painter.text(pos2(x, area.bottom() + 15.0), Align2::CENTER_CENTER, number, font.clone(), t.text);
    }
    let lines = BANDS * LINES_PER_BAND;
    // The tallest ridge at the back still fits.
    let tall = area.height() * 0.3;
    let apart = (area.height() - 1.15 * tall) / (lines - 1) as f32;
    let floor = |line: f32| area.bottom() - line * apart;
    for (line, word) in [((lines - 1) as f32, "High"), ((lines - 1) as f32 / 2.0, "Pitch"), (0.0, "Low")] {
        painter.text(pos2(area.left() - 12.0, floor(line) - 5.0), Align2::RIGHT_CENTER, text(word), font.clone(), t.text);
    }
    let colors = colors();
    for line in (0..lines).rev() {
        let b = line / LINES_PER_BAND;
        let (base, on) = (floor(line as f32), heard.on[b]);
        let color = if on { colors[b] } else { t.text_dim };
        let ridge = |now: bool| -> Vec<Pos2> {
            let points = (0..=ACROSS).map(|i| i as f32 / ACROSS as f32 * seconds).map(|s| pos2(plot.x(s), base - tall * plot.loud(line, s, now)));
            let mut points: Vec<Pos2> = points.collect();
            // The line ends where nothing more is heard.
            let last = points.iter().rposition(|p| base - p.y > 0.5).map_or(0, |i| i + 2);
            points.truncate(last);
            points
        };
        let now = ridge(true);
        if (heard.share[b] - 1.0).abs() > 0.004 && line % 2 == 1 {
            painter.extend(Shape::dashed_line(&ridge(false), Stroke::new(1.0, t.text_dim.gamma_multiply(0.7)), 2.0, 4.0));
        }
        let fill = t.slot_bg.lerp_to_gamma(color, if is_light() { 0.3 } else { 0.24 });
        let mut mesh = Mesh::default();
        for (i, p) in now.iter().enumerate() {
            mesh.colored_vertex(*p, fill);
            mesh.colored_vertex(pos2(p.x, base), fill);
            if i > 0 {
                let n = 2 * i as u32;
                mesh.add_triangle(n - 2, n - 1, n);
                mesh.add_triangle(n - 1, n, n + 1);
            }
        }
        painter.add(mesh);
        painter.add(Shape::line(now, Stroke::new(1.4, color)));
    }
    let mut dragged = false;
    for b in 0..BANDS {
        if let Some(rings) = heard.now(b) {
            let middle = (b * LINES_PER_BAND + LINES_PER_BAND / 2) as f32;
            let center = pos2(plot.x(rings).clamp(area.left(), area.right() + 10.0), floor(middle) - 3.0);
            dragged |= circle(app, ui, at, info, (b, center), &plot, glass);
        }
    }
    ui.data_mut(|d| {
        if dragged {
            d.insert_temp(held, (seconds, step));
        } else {
            d.remove::<(f32, f32)>(held);
        }
    });
}

/// Band `b`'s circle at `center`: a drag sets how long the band rings, the arrow keys turn its Decay by a percent, and a
/// double click returns it to what was recorded. Whether it is being dragged.
fn circle(
    app: &mut SoundApp,
    ui: &mut Ui,
    at: &ParamAt<'_>,
    info: &'static PluginInfo,
    (b, center): (usize, Pos2),
    plot: &Plot<'_>,
    glass: Rect,
) -> bool {
    let t = Tokens::current();
    let (band, on) = (&BAND_CONTROLS[b], plot.heard.on[b]);
    let (Some(p), Some(recorded)) = (info.param(band.decay), plot.heard.recorded(b)) else { return false };
    let words = ui.painter().layout_no_wrap(text(band.short).to_owned(), bold(10.0), if on { t.text_on(colors()[b]) } else { t.text });
    let radius = (words.size().max_elem() / 2.0 + 3.0).max(11.0);
    let id = ui.scope_id().with(("ring", band.decay));
    // A band that is off rings as it was recorded: there is nothing to drag.
    let sense = if on { Sense::click_and_drag() } else { Sense::hover() };
    let resp = ui.interact(Rect::from_center_size(center, Vec2::splat(2.0 * radius + 4.0)), id, sense);
    let v = plot.heard.share[b] * 100.0;
    let mut x = v;
    let grip = id.with("grip");
    let key = format!("param:{}:{}:{}", at.tid.0, at.slot, p.id);
    if resp.drag_started() {
        let press = ui.input(|i| i.pointer.press_origin()).unwrap_or(center);
        // A drag is an undo step of its own.
        if app.engine.merge_key() == Some(key.as_str()) {
            app.engine.end_merge();
        }
        ui.data_mut(|d| d.insert_temp(grip, center.x - press.x));
    }
    if resp.dragged() && ui.input(|i| i.key_pressed(Key::Escape)) {
        app.engine.cancel_merge(&key);
        ui.data_mut(|d| d.remove::<f32>(grip));
        ui.ctx().stop_dragging();
    } else if resp.dragged()
        && let (Some(grip), Some(pos)) = (ui.data(|d| d.get_temp::<f32>(grip)), resp.interact_pointer_pos())
    {
        let seconds = (pos.x + grip - plot.area.left()) / plot.area.width() * plot.seconds;
        x = p.clamp((100.0 * seconds / recorded).round());
    }
    if on && (resp.double_clicked() || resp.clicked() && ui.input(|i| i.modifiers.alt)) {
        x = p.default;
    }
    if resp.has_focus() {
        let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        let by = ui.input(|i| {
            let presses = |keys: [Key; 2]| keys.map(|k| i.num_presses(k)).into_iter().sum::<usize>() as f32;
            presses([Key::ArrowUp, Key::ArrowRight]) - presses([Key::ArrowDown, Key::ArrowLeft])
        });
        x = p.clamp(x + by);
    }
    ui.input(|i| {
        let asked = |action| i.num_accesskit_action_requests(id, action) as f32;
        x = p.clamp(x + asked(Action::Increment) - asked(Action::Decrement));
        for request in i.accesskit_action_requests(id, Action::SetValue) {
            if let Some(ActionData::NumericValue(to)) = request.data
                && to.is_finite()
            {
                x = p.clamp(to as f32);
            }
        }
    });
    // The name starts with what the circle shows.
    let name = format!("{}, {}", text(band.short), text(p.name));
    let value = format!("{}, {}", p.format(x), seconds_text(recorded * x / 100.0));
    resp.widget_info(|| egui::WidgetInfo::slider(on, f64::from(x), &name));
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_min_numeric_value(f64::from(p.min));
        node.set_max_numeric_value(f64::from(p.max));
        node.set_value(value.as_str());
        if on {
            [Action::SetValue, Action::Increment, Action::Decrement].into_iter().for_each(|action| node.add_action(action));
        }
    });
    if x != v && on {
        edit_param(app, ui, at, p, text(p.name), [v, x], None);
    }
    let painter = ui.painter_at(glass);
    painter.circle_filled(center, radius + 1.5, if is_light() { t.slot_face[0] } else { t.border });
    if on {
        painter.circle_filled(center, radius, colors()[b]);
    } else {
        painter.circle(center, radius, t.slot_bg, Stroke::new(1.5, t.text));
    }
    let ink = if on { t.text_on(colors()[b]) } else { t.text };
    painter.galley(Align2::CENTER_CENTER.anchor_size(center, words.size()).min, words, ink);
    if resp.has_focus() {
        painter.circle_stroke(center, radius + 3.0, Stroke::new(2.0, t.text));
    }
    let dragged = resp.dragged();
    resp.on_hover_text(format!("{name}: {value}"));
    dragged
}

/// The picture of the response: the image file that belongs to it, or its sound over time, high pitches at the top.
fn picture(app: &mut SoundApp, ui: &mut Ui, ins: &Insert, (heard, ringing): (&Heard, &Ringing), glass: Rect, skin: Option<&Skin>) {
    let t = Tokens::current();
    let painter = ui.painter_at(glass);
    let place = glass.shrink(1.0);
    let name = ins.sample.and_then(|id| app.engine.session().source(id)).map(|s| s.name.clone()).unwrap_or_default();
    let said = |ui: &Ui, what: &str| {
        let resp = ui.interact(glass, ui.scope_id().with("reverb picture"), Sense::hover());
        let label = format!("{}: {name}", text(what));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &label));
    };
    let Some(found) = picture_file(app, ui, ins) else { return };
    if let Some((file, changed)) = found {
        let budget = TextureBudget::new(64 * 1024 * 1024, 16).uploads(1, 64 * 1024 * 1024);
        let options = LoaderOptions::new().store(TextureStoreOptions::thumbnails().budget(budget));
        let loader: TextureLoader<PathBuf> = TextureLoader::in_context(ui.ctx(), "impulse pictures", options);
        let read = || {
            let file = file.clone();
            move |_: &_| read_picture(&file).map(Into::into).ok_or(LoadFailure::Unreadable)
        };
        match loader.request(ui.ctx(), &file, Revision::of(&changed), Priority::VISIBLE, read) {
            TextureState::Ready(texture) => {
                // It fills the display, its shape kept: what is too high or too wide is cut evenly.
                let (size, room) = (texture.size_vec2(), place.size());
                let zoom = (room.x / size.x.max(1.0)).max(room.y / size.y.max(1.0));
                let part = room / (size * zoom);
                let uv = Rect::from_center_size(pos2(0.5, 0.5), part);
                painter.add(egui::epaint::RectShape::filled(place, 4.0, Color32::WHITE).with_texture(texture.id, uv));
                said(ui, "Picture of the impulse response");
                return;
            }
            TextureState::Loading { .. } => return,
            _ => {}
        }
    }
    let (seconds, _) = scale(heard);
    let plot = Plot { area: place, seconds, heard, ringing };
    sound_picture(&painter, &plot);
    said(ui, "Sound of the impulse response, pitch over time");
    if glass.width() > 500.0 {
        let hint = text("For a picture here, put an image with the same name beside the response's file");
        let font = skin.map_or(regular(11.0), |skin| skin.font(regular(11.0)));
        let words = painter.layout_no_wrap(hint.to_owned(), font, t.text);
        let at = Align2::RIGHT_TOP.anchor_size(glass.right_top() + vec2(-12.0, 10.0), words.size());
        painter.rect_filled(at.expand2(vec2(6.0, 3.0)), 4.0, t.slot_bg.gamma_multiply(0.8));
        painter.galley(at.min, words, t.text);
    }
}

/// The response's sound: time to the right, pitch upwards, in the bands' colours.
fn sound_picture(painter: &Painter, plot: &Plot<'_>) {
    let ground = Tokens::current().slot_bg;
    let (colors, lines) = (colors(), BANDS * LINES_PER_BAND);
    let mut mesh = Mesh::default();
    for line in 0..lines {
        let y = egui::lerp(plot.area.bottom()..=plot.area.top(), line as f32 / (lines - 1) as f32);
        // Each band has its colour in its middle, and runs into its neighbours' from there.
        let band = ((line as f32 - (LINES_PER_BAND / 2) as f32) / LINES_PER_BAND as f32).clamp(0.0, (BANDS - 1) as f32);
        let color = colors[band as usize].lerp_to_gamma(colors[(band as usize + 1).min(BANDS - 1)], band.fract());
        for i in 0..=ACROSS {
            let time = i as f32 / ACROSS as f32 * plot.seconds;
            let loud = plot.loud(line, time, true).min(1.0);
            mesh.colored_vertex(pos2(plot.x(time), y), ground.lerp_to_gamma(color, loud * loud));
            if line > 0 && i > 0 {
                let (here, below) = ((line * (ACROSS + 1) + i) as u32, ((line - 1) * (ACROSS + 1) + i) as u32);
                mesh.add_triangle(below - 1, below, here);
                mesh.add_triangle(below - 1, here, here - 1);
            }
        }
    }
    painter.add(mesh);
}

/// Reads an image file, made to fit a display. Slow: for a background job.
fn read_picture(file: &Path) -> Option<ColorImage> {
    let mut reader = image::ImageReader::open(file).ok()?.with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(LARGEST), Some(LARGEST));
    reader.limits(limits);
    let picture = reader.decode().inspect_err(|e| log::warn!("picture of an impulse response: {e}")).ok()?;
    let picture = if picture.width().max(picture.height()) > PICTURE {
        picture.resize(PICTURE, PICTURE, image::imageops::FilterType::Triangle)
    } else {
        picture
    };
    let all = picture.into_rgb8();
    Some(ColorImage::from_rgb([all.width() as usize, all.height() as usize], all.as_raw()))
}

/// An image file, and when it was changed.
type Found = Option<(PathBuf, Option<std::time::SystemTime>)>;

/// The search for the image that belongs to a response. A drive that doesn't answer holds up its thread, not the window.
#[derive(Default)]
struct Search {
    /// When it was first asked for, and when a thread last set out.
    first: Option<f64>,
    begun: f64,
    running: bool,
    /// What was found last; `None` before the first answer.
    found: Option<Found>,
}

/// The image file that belongs to the response `ins` plays; `None` while the first look for it is new.
fn picture_file(app: &mut SoundApp, ui: &Ui, ins: &Insert) -> Option<Found> {
    let Some(source) = ins.sample.and_then(|id| app.engine.session().source(id)) else { return Some(None) };
    let key = format!("{}|{}|{}", source.name, source.frames, source.channels);
    let id = egui::Id::unique(("impulse picture", &source.path, &key, &app.ui.impulse_folder));
    let now = ui.input(|i| i.time);
    let search = ui.data_mut(|d| Arc::clone(d.get_temp_mut_or_default::<Arc<Mutex<Search>>>(id)));
    let mut state = search.lock().unwrap_or_else(PoisonError::into_inner);
    let first = *state.first.get_or_insert(now);
    if !state.running && (state.found.is_none() || now - state.begun >= LOOK_AGAIN) {
        let session = app.engine.path.as_ref().and_then(|p| Path::new(p).parent()).unwrap_or(Path::new(""));
        let mut files = vec![session.join(&source.path)];
        if !app.ui.impulse_folder.is_empty() {
            files.push(Path::new(&app.ui.impulse_folder).join(format!("{}.wav", source.name)));
        }
        let remembered = app.ui.impulse_pictures.get(&key).map(PathBuf::from);
        let (answer, ctx) = (Arc::clone(&search), ui.ctx().clone());
        let work = move || {
            let file = files.iter().find_map(|f| beside(f)).or(remembered.filter(|p| p.is_file()));
            let found = file.map(|f| {
                let changed = std::fs::metadata(&f).and_then(|m| m.modified()).ok();
                (f, changed)
            });
            let mut state = answer.lock().unwrap_or_else(PoisonError::into_inner);
            state.running = false;
            if state.found.as_ref() != Some(&found) {
                state.found = Some(found);
                ctx.request_repaint();
            }
        };
        (state.begun, state.running) = (now, true);
        // Where there are no threads (the browser) there are no folders to look in either.
        if std::thread::Builder::new().name("impulse-picture".into()).spawn(work).is_err() {
            (state.running, state.found) = (false, Some(None));
        }
    }
    let Some(found) = state.found.clone() else {
        // The response's sound is drawn meanwhile, but not for a blink.
        let left = first + LOOK_FIRST - now;
        if left <= 0.0 {
            return Some(None);
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
        return None;
    };
    if let Some(path) = found.as_ref().and_then(|(f, _)| f.to_str())
        && app.ui.impulse_pictures.get(&key).is_none_or(|known| known != path)
        && app.ui.impulse_pictures.len() < MOST_PICTURES
    {
        app.ui.impulse_pictures.insert(key, path.to_owned());
    }
    Some(found)
}

/// The image beside the audio file `file`: the one with its name, or else the only one in its folder, unless that has
/// the name of another file there.
fn beside(file: &Path) -> Option<PathBuf> {
    let image = |p: &Path| p.extension().and_then(|e| e.to_str()).is_some_and(|e| PICTURE_KINDS.iter().any(|k| e.eq_ignore_ascii_case(k)));
    let stem = file.file_stem()?;
    let files: Vec<PathBuf> = std::fs::read_dir(file.parent()?).ok()?.take(MOST_FILES + 1).flatten().map(|e| e.path()).collect();
    let mut images = files.iter().filter(|p| image(p));
    if let Some(own) = images.clone().find(|p| p.file_stem().is_some_and(|s| s.eq_ignore_ascii_case(stem))) {
        return Some(own.clone());
    }
    let only = images.next().filter(|_| files.len() <= MOST_FILES)?;
    let others = files.iter().filter(|p| p.file_stem() == only.file_stem()).count() > 1;
    (images.next().is_none() && !others).then(|| only.clone())
}
