//! CleanQ's full editor: the top bar, the graph with a curve and a node per band, and the selected
//! band's card. Author @s0lidr0ck: their own editor for their own EQ, brought here from their
//! repository (s0lidr0ck/FreeDAWm at fbe3471209190351360b78ef2699a1e3f082893a), Apache-2.0 OR MIT.
//!
//! Every change goes through `mix.insert_params` (the engine's bypass through `mix.insert_bypass`),
//! the commands the parameter list, the control channel, the CLI and agents use, so each one is an
//! undo step and a drag, a wheel run or a value-box drag is one. Colours come from the theme's
//! [`CleanQColours`]. Every control takes the keyboard focus, and a focused node is the selected band:
//! the arrows move it, Page Up and Page Down turn its Q, Delete removes it, D makes it dynamic and S
//! sweeps it.
//!
//! In Touch, Latch and Write a hand edit of one control (a node, the wheel on it, a value field, a
//! key, a toggle, the Out slider) is reported to the automation pass before it is sent. Adding or
//! removing a band, A/B, the sweep and the solo are not.
//!
//! Not drawn here, because SoundCraft's CleanQ has no engine part for them yet: the analyser (its
//! Pre, Post and Hold buttons and the press on its trace), the auto gain's read-out and a dynamic
//! band's live movement (no live value reaches the window).

mod card;
mod glyphs;
mod graph;
mod widgets;

use egui::{Align2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use serde_json::{Map, Value, json};
use soundcraft_dsp::plugins::cleanq::{self as cq, dsp as q};
use soundcraft_model::{Insert, TrackId};

use super::SoundApp;
use crate::localization::text as tr;
use crate::theme::{CleanQColours, Tokens, bold, regular};
use widgets::{Btn, button};

/// The editor's size: the FreeDAWm version's width, and the height the window's parameter list used to take
/// given to the graph.
pub(super) const SIZE: Vec2 = vec2(1010.0, 660.0);

const FREQ_MIN: f64 = 10.0;
const FREQ_MAX: f64 = 30_000.0;
/// The highest frequency a band can take (the parameter's top).
const BAND_FREQ_MAX: f64 = 20_000.0;
const PAD_X: f32 = 10.0;
const TOP_BAR_H: f32 = 40.0;
const BTN_H: f32 = 24.0;
const BTN_GAP: f32 = 6.0;
/// The frequency scale under the plot.
const SCALE_H: f32 = 14.0;
const EDGE_INSET: f32 = 9.0;
/// The gain ranges the graph can show (Range), in dB either side of 0.
const RANGES: [i32; 5] = [6, 12, 18, 24, 30];

fn freq_norm(f: f64) -> f64 {
    let f = if f.is_finite() { f.clamp(FREQ_MIN, FREQ_MAX) } else { 1000.0 };
    (f / FREQ_MIN).ln() / (FREQ_MAX / FREQ_MIN).ln()
}

fn norm_freq(x: f64) -> f64 {
    FREQ_MIN * (FREQ_MAX / FREQ_MIN).powf(if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.5 })
}

/// The distance between the gain grid's lines for a range.
fn db_step(range: i32) -> i32 {
    if range <= 6 {
        1
    } else if range <= 18 {
        3
    } else {
        6
    }
}

fn format_freq(hz: f64) -> String {
    if hz >= 10_000.0 {
        format!("{:.1} kHz", hz / 1000.0)
    } else if hz >= 1000.0 {
        format!("{:.2} kHz", hz / 1000.0)
    } else if hz >= 100.0 {
        format!("{} Hz", hz.round() as i64)
    } else {
        format!("{hz:.1} Hz")
    }
}

fn format_gain(db: f64) -> String {
    if db.abs() < 0.05 { "0.0 dB".into() } else { format!("{}{db:.1} dB", if db > 0.0 { "+" } else { "" }) }
}

fn format_q(q: f64) -> String {
    if q < 1.0 { format!("{q:.3}") } else { format!("{q:.2}") }
}

/// The note nearest `hz` and how far off it is in cents ("A4", "C#3 +12c").
fn note_name(hz: f64) -> String {
    const N: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    if hz <= 0.0 || !hz.is_finite() {
        return String::new();
    }
    let n = 12.0 * (hz / 440.0).log2() + 69.0;
    let r = n.round() as i32;
    let cents = ((n - f64::from(r)) * 100.0).round() as i32;
    let name = N.get(r.rem_euclid(12) as usize).copied().unwrap_or("");
    let mut s = format!("{name}{}", r.div_euclid(12) - 1);
    if cents != 0 {
        s += &format!("{}{cents}c", if cents > 0 { " +" } else { " " });
    }
    s
}

/// `col` at `alpha` (0 to 1) of its own alpha.
fn al(col: Color32, alpha: f32) -> Color32 {
    col.gamma_multiply(alpha.clamp(0.0, 1.0))
}

// ---------------------------------------------------------------- the bands
#[derive(Clone, Copy, Default, Debug)]
struct BandV {
    slot: usize,
    on: i32,
    kind: i32,
    place: i32,
    slope: i32,
    dyn_: bool,
    freq: f64,
    gain: f64,
    q: f64,
}

impl BandV {
    fn used(&self) -> bool {
        self.on >= q::ON_BYPASSED
    }
    fn active(&self) -> bool {
        self.on == q::ON_ACTIVE
    }
    /// Bells and shelves have a gain; the cuts, notch and band pass do not.
    fn has_gain(&self) -> bool {
        self.kind <= q::TYPE_HIGH_SHELF
    }
}

/// The value of `id` on the insert, its default when unset, clamped to its range.
fn pv(ins: &Insert, id: &str) -> f32 {
    cq::CLEANQ_INFO.param(id).map_or(0.0, |p| p.clamp(ins.params.get(id).copied().unwrap_or(p.default)))
}

/// The id of a band's field (`cq::F_*`).
fn bp(slot: usize, field: usize) -> &'static str {
    cq::CLEANQ_INFO.params.get(cq::band_param(slot, field)).map_or("", |p| p.id)
}

fn choice(v: f32) -> i32 {
    if v.is_finite() { v.round() as i32 } else { 0 }
}

fn bands_of(ins: &Insert) -> [BandV; cq::NUM_BANDS] {
    std::array::from_fn(|s| {
        let g = |f: usize| pv(ins, bp(s, f));
        BandV {
            slot: s,
            on: choice(g(cq::F_ON)),
            kind: choice(g(cq::F_TYPE)),
            place: choice(g(cq::F_PLACE)),
            slope: choice(g(cq::F_SLOPE)),
            dyn_: g(cq::F_DYN) > 0.5,
            freq: f64::from(g(cq::F_FREQ)),
            gain: f64::from(g(cq::F_GAIN)),
            q: f64::from(g(cq::F_Q)),
        }
    })
}

/// The band's name, as its card heads it and its node is called ("Band 3").
fn band_name(slot: usize) -> String {
    format!("{} {}", tr("Band"), slot + 1)
}

// ---------------------------------------------------------------- the editor's state
#[derive(Clone, Copy, Default, Debug)]
struct Sweep {
    active: bool,
    q: f32,
    /// The stored solo before the sweep set it, put back when the sweep ends other than by Cut it.
    solo: f32,
}

#[derive(Clone, Copy, Debug)]
struct NodeDrag {
    slot: usize,
    start: Pos2,
    freq: f64,
    gain: f64,
    /// Ctrl's axis lock: 0 not yet chosen, 1 across, 2 up and down.
    axis: u8,
}

/// One band's curve, kept while what it is drawn from stays the same.
#[derive(Clone, Default)]
struct BandCurve {
    key: u64,
    db: Vec<f32>,
}

/// A wheel run that began on a node and has not gone far enough to say whether it turns the Q or scrolls the view.
#[derive(Clone, Copy)]
struct Begun {
    /// The band it began on: movement over another band does not add to it.
    slot: usize,
    /// Its movement so far, in notches.
    way: Vec2,
    /// The scrolling held back from the view meanwhile: given back when the run turns out to scroll or the wheel goes on
    /// elsewhere, dropped when it turns this band's Q.
    held: Vec2,
    /// When it last moved.
    at: f64,
}

/// Everything the editor holds that is not a parameter: the selection, the gestures in progress,
/// the A/B snapshot and the curves. Kept per insert in egui's memory.
#[derive(Clone)]
struct Editor {
    selected: Option<usize>,
    range: i32,
    sweeps: [Sweep; cq::NUM_BANDS],
    drag: Option<NodeDrag>,
    /// The band soloed while Alt is held on its node (an audition: `mix.insert_audition`).
    soloing: Option<usize>,
    /// A corner shortcut being dragged: its band type and where the pointer is.
    shortcut: Option<(i32, Pos2)>,
    /// The other A/B slot's parameters, once there is one.
    ab_other: Option<Vec<(&'static str, f32)>>,
    on_b: bool,
    message: Option<(String, f64)>,
    /// The band the wheel last turned and when: a run of turns is one undo step.
    wheel: Option<(usize, f64)>,
    wheel_run: u64,
    /// Wheel movement short of a whole notch (a trackpad scrolls in small steps).
    wheel_rest: f32,
    /// When the wheel last moved in a run that didn't begin on a node, or went on beside the one it turned: such a run
    /// scrolls, and turns no Q.
    scrolled: Option<f64>,
    /// The wheel's movement on a node before its way is clear.
    begun: Option<Begun>,
    /// The engine's count of inserts retaken as of last frame (see `Engine::inserts_retaken`).
    moves: u64,
    /// The newest parameter edit read as of last frame (see `Engine::insert_edits_since`).
    edits: u64,
    curves: Vec<BandCurve>,
    total: Vec<f32>,
    /// A node to give the keyboard focus to on the next frame.
    focus_node: Option<usize>,
    /// Give the keyboard focus to the graph on the next frame (the band card's Close).
    focus_graph: bool,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            selected: None,
            range: 18,
            sweeps: [Sweep::default(); cq::NUM_BANDS],
            drag: None,
            soloing: None,
            shortcut: None,
            ab_other: None,
            on_b: false,
            message: None,
            wheel: None,
            wheel_run: 0,
            wheel_rest: 0.0,
            scrolled: None,
            begun: None,
            moves: 0,
            edits: 0,
            curves: Vec::new(),
            total: Vec::new(),
            focus_node: None,
            focus_graph: false,
        }
    }
}

#[derive(Clone, Copy)]
struct Geo {
    plot: Rect,
    range: f64,
}

impl Geo {
    fn fx(&self, hz: f64) -> f32 {
        self.plot.left() + (freq_norm(hz) * f64::from(self.plot.width())) as f32
    }
    fn xf(&self, x: f32) -> f64 {
        norm_freq(f64::from(x - self.plot.left()) / f64::from(self.plot.width().max(1.0)))
    }
    fn gy(&self, db: f64) -> f32 {
        let t = (0.5 - db / (2.0 * self.range)).clamp(-0.2, 1.2);
        self.plot.top() + (t * f64::from(self.plot.height())) as f32
    }
    fn yg(&self, y: f32) -> f64 {
        let t = f64::from(y - self.plot.top()) / f64::from(self.plot.height().max(1.0));
        (0.5 - t) * 2.0 * self.range
    }
    /// Where a band's node is drawn: a gain beyond the range shown puts it on the edge, where it
    /// can still be grabbed.
    fn node(&self, b: &BandV) -> Pos2 {
        let y = self.gy(if b.has_gain() { b.gain } else { 0.0 }).clamp(self.plot.top(), self.plot.bottom());
        pos2(self.fx(b.freq), y)
    }
    /// The gain one point up the graph is worth.
    fn db_per_point(&self) -> f64 {
        2.0 * self.range / f64::from(self.plot.height().max(1.0))
    }
}

/// What every part of the editor needs this frame.
struct Cx<'a> {
    tid: TrackId,
    slot: usize,
    ins: &'a Insert,
    bands: [BandV; cq::NUM_BANDS],
    geo: Geo,
    graph: Rect,
    sr: f64,
    /// The insert plays one channel (a mono track): a Side band changes nothing there.
    mono: bool,
    c: CleanQColours,
}

impl Cx<'_> {
    fn band(&self, slot: usize) -> Option<BandV> {
        self.bands.get(slot).copied().filter(BandV::used)
    }
    fn first_free(&self) -> Option<usize> {
        self.bands.iter().find(|b| b.on == q::ON_FREE).map(|b| b.slot)
    }
    fn band_colour(&self, slot: usize) -> Color32 {
        self.c.bands[slot % self.c.bands.len()]
    }
    fn place_colour(&self, place: i32) -> Color32 {
        self.c.places[place.clamp(0, 4) as usize]
    }
    /// The band is switched on and changes this insert's sound, so it counts toward the sum.
    fn heard(&self, b: &BandV) -> bool {
        b.active() && q::place_heard(b.place, self.mono)
    }
}

// ---------------------------------------------------------------- commands
/// Sets the parameters in `list` that change, as one undo step, or joined to the gesture `merge`.
/// With `by_hand`, each that changes is also reported as moved by a hand, for the automation
/// pass, before the command runs; the solo is never reported, as it only helps to listen.
fn send(app: &mut SoundApp, cx: &Cx, list: &[(&str, f32)], merge: Option<&str>, by_hand: bool) {
    let mut set = Map::new();
    let mut moved = Vec::new();
    {
        // Against the insert as it is now: an earlier command this frame may have changed it.
        let session = app.engine.session();
        let now = session.track(cx.tid).and_then(|t| t.mixer.inserts.get(cx.slot)?.as_ref()).unwrap_or(cx.ins);
        for (id, v) in list {
            let Some(p) = cq::CLEANQ_INFO.param(id) else { continue };
            let v = p.clamp(*v);
            if (pv(now, id) - v).abs() > 1e-6 {
                set.insert((*id).to_string(), json!(v));
                if by_hand && *id != "solo" {
                    moved.push((*id, v));
                }
            }
        }
    }
    if set.is_empty() {
        return;
    }
    for (id, v) in moved {
        app.touch_panel_param(cx.tid, cx.slot, id, v);
    }
    let p = json!({"track": cx.tid.0, "slot": cx.slot, "params": Value::Object(set)});
    let r = match merge {
        Some(key) => app.engine.execute_merged("mix.insert_params", &p, &merge_key(cx, key)),
        None => {
            // A step of its own, left open for the next frame: a sweep this edit ends puts its
            // solo back there, and that belongs to the same Undo.
            app.engine.end_merge();
            app.keep_merge = true;
            let key = merge_key(cx, &format!("edit-{}", app.engine.revision));
            app.engine.execute_merged("mix.insert_params", &p, &key)
        }
    };
    if let Err(e) = r {
        app.ui.status = e.to_string();
    }
}

/// Solo `band` (0-based) of this insert for listening, beside the session, or stop what the
/// editor holds (`None`).
fn audition(app: &mut SoundApp, cx: &Cx, band: Option<usize>) {
    match band {
        Some(b) => {
            if let Err(e) = app.hold_audition(cx.tid, cx.slot, b + 1) {
                app.ui.status = e;
            }
        }
        None => app.release_held_auditions(),
    }
}

/// The engine's merge key for the gesture `key` on this insert.
fn merge_key(cx: &Cx, key: &str) -> String {
    format!("cleanq:{}:{}:{key}", cx.tid.0, cx.slot)
}

/// The gesture key of the current wheel run.
fn wheel_key(st: &Editor, band: usize) -> String {
    format!("wheel-{band}-{}", st.wheel_run)
}

/// An edit of a single control by hand: a lane is written for it in Touch, Latch and Write.
fn params(app: &mut SoundApp, cx: &Cx, list: &[(&str, f32)]) {
    send(app, cx, list, None, true);
}

fn params_merged(app: &mut SoundApp, cx: &Cx, list: &[(&str, f32)], key: &str) {
    send(app, cx, list, Some(key), true);
}

/// A change that sets several values at once or only helps to listen (a band added or removed, the
/// A/B switch, the sweep, the solo): no lane is written for it.
fn params_unrecorded(app: &mut SoundApp, cx: &Cx, list: &[(&str, f32)]) {
    send(app, cx, list, None, false);
}

/// Ends the gesture in progress, so the next change is an undo step of its own.
fn end_gesture(app: &mut SoundApp) {
    app.engine.end_merge();
}

/// Adds a band of `kind` at `hz` and `gain` in the first free slot: Q 1, Stereo, 12 dB/oct, active,
/// and selects it. Nothing when all 24 are in use. A solo left on the free slot (its band freed by
/// a command) is no solo, so the new band doesn't inherit it.
fn add_band(app: &mut SoundApp, cx: &Cx, st: &mut Editor, kind: i32, hz: f64, gain: f64) -> Option<usize> {
    let Some(slot) = cx.first_free() else {
        st.message = Some((tr("All 24 bands are in use").to_string(), 0.0));
        return None;
    };
    let gain = if kind == q::TYPE_LOW_CUT || kind == q::TYPE_HIGH_CUT { 0.0 } else { gain };
    let list = [
        (bp(slot, cq::F_FREQ), hz.clamp(FREQ_MIN, BAND_FREQ_MAX) as f32),
        (bp(slot, cq::F_GAIN), gain.clamp(-30.0, 30.0) as f32),
        (bp(slot, cq::F_Q), 1.0),
        (bp(slot, cq::F_TYPE), kind as f32),
        (bp(slot, cq::F_PLACE), q::PLACE_STEREO as f32),
        (bp(slot, cq::F_SLOPE), 1.0),
        (bp(slot, cq::F_DYN), 0.0),
        (bp(slot, cq::F_ON), q::ON_ACTIVE as f32),
    ];
    let stale = choice(pv(cx.ins, "solo")) == slot as i32 + 1;
    let solo = [("solo", 0.0)];
    params_unrecorded(app, cx, &[&list[..], if stale { &solo[..] } else { &[] }].concat());
    select(st, Some(slot));
    st.focus_node = Some(slot);
    Some(slot)
}

fn select(st: &mut Editor, slot: Option<usize>) {
    st.selected = slot;
}

/// Delete a band, in one step with the solo: a solo on it goes, and its sweep puts back the solo it
/// replaced (none, if that was this band too). A sweep elsewhere forgets a saved solo on it.
fn remove_band(app: &mut SoundApp, cx: &Cx, st: &mut Editor, slot: usize) {
    let this = (slot + 1) as f32;
    let cur = pv(cx.ins, "solo");
    let mut solo = if cur == this { 0.0 } else { cur };
    if let Some(sw) = st.sweeps.get(slot).filter(|sw| sw.active && cur == this) {
        solo = if sw.solo == this { 0.0 } else { sw.solo };
    }
    params_unrecorded(app, cx, &[(bp(slot, cq::F_ON), q::ON_FREE as f32), ("solo", solo)]);
    if let Some(s) = st.sweeps.get_mut(slot) {
        *s = Sweep::default();
    }
    for sw in &mut st.sweeps {
        if sw.solo == this {
            sw.solo = 0.0;
        }
    }
    if st.selected == Some(slot) {
        select(st, None);
    }
}

fn toggle_dyn(app: &mut SoundApp, cx: &Cx, slot: usize) {
    if cx.band(slot).is_some_and(|b| b.has_gain()) {
        let on = pv(cx.ins, bp(slot, cq::F_DYN)) > 0.5;
        params(app, cx, &[(bp(slot, cq::F_DYN), if on { 0.0 } else { 1.0 })]);
    }
}

fn toggle_solo(app: &mut SoundApp, cx: &Cx, slot: usize) {
    let cur = choice(pv(cx.ins, "solo"));
    params_unrecorded(app, cx, &[("solo", if cur == slot as i32 + 1 { 0.0 } else { (slot + 1) as f32 })]);
}

/// The sweep: the first press parks a narrow +12 dB boost and solos it, to find a problem by ear;
/// the second turns it into a -6 dB cut at least as narrow as Q 6 and ends the solo.
/// The boost a sweep parks: its gain and Q.
const SWEEP_DB: f32 = 12.0;
const SWEEP_Q: f32 = 12.0;

fn toggle_sweep(app: &mut SoundApp, cx: &Cx, st: &mut Editor, slot: usize) {
    let Some(b) = cx.band(slot) else { return };
    if !b.has_gain() {
        return;
    }
    // The sweep's own step retakes nothing.
    st.moves = app.engine.inserts_retaken(cx.tid, cx.slot);
    let Some(sw) = st.sweeps.get_mut(slot) else { return };
    if sw.active {
        sw.active = false;
        let qv = sw.q.max(6.0);
        params_unrecorded(app, cx, &[(bp(slot, cq::F_GAIN), -6.0), (bp(slot, cq::F_Q), qv), ("solo", 0.0)]);
    } else {
        // As the insert is now: a key earlier in this frame may have changed it.
        let now = app.engine.session().track(cx.tid).and_then(|t| t.mixer.inserts.get(cx.slot)?.as_ref()).unwrap_or(cx.ins);
        sw.active = true;
        sw.solo = pv(now, "solo");
        sw.q = pv(now, bp(slot, cq::F_Q));
        params_unrecorded(app, cx, &[(bp(slot, cq::F_GAIN), SWEEP_DB), (bp(slot, cq::F_Q), SWEEP_Q), ("solo", (slot + 1) as f32)]);
    }
}

/// One gain or Q step of `slot`'s band by key. A sweep on it ends with this step and puts its solo
/// back in it, so another key in the same frame can't take the solo into its own Undo.
fn step_ending_sweep(app: &mut SoundApp, cx: &Cx, st: &mut Editor, slot: usize, step: (&str, f32)) {
    match st.sweeps.get_mut(slot).filter(|sw| sw.active) {
        Some(sw) => {
            sw.active = false;
            params(app, cx, &[step, ("solo", sw.solo)]);
        }
        None => params(app, cx, &[step]),
    }
}

/// What an A/B slot holds: every parameter but the solo.
fn snapshot(ins: &Insert) -> Vec<(&'static str, f32)> {
    cq::CLEANQ_INFO.params.iter().filter(|p| p.id != "solo").map(|p| (p.id, pv(ins, p.id))).collect()
}

// ---------------------------------------------------------------- the editor
/// Seconds without movement that end a run of the wheel.
const WHEEL_PAUSE: f64 = 0.4;
/// What the plugin window adds above and below the editor: its title, its row of buttons and its margins.
pub(super) const WINDOW_CHROME: Vec2 = vec2(20.0, 84.0);

/// The editor in its window: whole where the screen has room, and scrolling on a screen too small for it.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, ins: &Insert) {
    let room = ui.ctx().content_rect().size() - WINDOW_CHROME;
    if room.x >= SIZE.x && room.y >= SIZE.y {
        editor(app, ui, tid, slot, ins);
        return;
    }
    // The bar of a view that scrolls one way takes room from the other.
    let bar = ui.spacing().scroll.allocated_width();
    let wanted = SIZE + vec2(if room.y < SIZE.y { bar } else { 0.0 }, if room.x < SIZE.x { bar } else { 0.0 });
    let view = wanted.min(room);
    egui::ScrollArea::both()
        .id_salt(("cleanq-scroll", tid.0, slot))
        .max_width(view.x)
        .max_height(view.y)
        .min_scrolled_width(view.x)
        .min_scrolled_height(view.y)
        .show(ui, |ui| {
            editor(app, ui, tid, slot, ins);
            // egui doesn't scroll to a control Tab moves the focus to: bring one of the editor's into view. A press with
            // the pointer doesn't: the control is under it, and scrolling would pull it away from a drag.
            let ctx = ui.ctx().clone();
            let pressed = ctx.input(|i| i.pointer.any_pressed());
            let gained = ctx.memory(|m| m.focused().filter(|id| !pressed && !m.had_focus_last_frame(*id)));
            if let Some(rect) = gained.and_then(|id| ctx.read_response(id)).map(|r| r.rect).filter(|r| ui.min_rect().contains(r.center())) {
                ui.scroll_to_rect(rect, None);
            }
        });
}

/// Draws CleanQ's editor for the insert in `slot` of track `tid`.
fn editor(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, ins: &Insert) {
    let (ed, _) = ui.allocate_exact_size(SIZE, Sense::hover());
    let id = Id::unique(("cleanq-editor", tid.0, slot));
    let mut st = ui.data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<Editor>(id)));
    let c = Tokens::current().cleanq;
    let bar = Rect::from_min_size(ed.min, vec2(ed.width(), TOP_BAR_H));
    let graph = Rect::from_min_max(pos2(ed.min.x, bar.bottom()), ed.max);
    let plot = Rect::from_min_max(pos2(graph.min.x, graph.min.y + EDGE_INSET), pos2(graph.max.x, graph.max.y - SCALE_H - EDGE_INSET));
    let s = app.engine.session();
    let sr = s.sample_rate.as_f64();
    // As playback prepares the insert: one channel on a mono track (not a mono instrument).
    let mono = s.track(tid).is_some_and(|t| soundcraft_mix::strip_processing_format(t, soundcraft_mix::main_channels(s)).channels() == 1);
    let cx = Cx { tid, slot, ins, bands: bands_of(ins), geo: Geo { plot, range: f64::from(st.range) }, graph, sr, mono, c };
    if st.selected.is_some_and(|s| cx.band(s).is_none()) && st.drag.is_none() {
        st.selected = None;
    }
    // A sweep lasts while its boost stays parked and its band soloed. A hand edit of the gain or Q
    // ends it and puts the solo back, folded into that edit's gesture when one is open; Undo or
    // Redo that ends it has put the solo where history had it, and an insert replaced, moved or
    // reopened is not the one the sweep was on, so its solo stays as it is.
    let moves = app.engine.inserts_retaken(cx.tid, cx.slot);
    let moved = moves != st.moves;
    st.moves = moves;
    // The bands freed since last frame, also those filled again since: a saved solo names the
    // band that was there, not whatever took its slot. `None`: too many edits to tell.
    let (seen, edits) = app.engine.insert_edits_since(cx.tid, cx.slot, st.edits);
    st.edits = seen;
    let freed = |band: usize| edits.as_ref().is_none_or(|list| list.iter().any(|&(id, v)| id == bp(band, cq::F_ON) && choice(v) == q::ON_FREE));
    let solo = pv(cx.ins, "solo");
    let mut restore = None;
    for (slot, sw) in st.sweeps.iter_mut().enumerate() {
        if !sw.active {
            continue;
        }
        // A saved solo on a band freed since (by any path, even when a band took its slot again
        // before this frame) is no solo: dropped now, before the restore can solo the new band.
        if let Some(saved) = usize::try_from(choice(sw.solo) - 1).ok()
            && (cx.band(saved).is_none() || freed(saved))
        {
            sw.solo = 0.0;
        }
        let swept = (slot + 1) as f32;
        let parked = cx.band(slot).is_some_and(|b| b.gain as f32 == SWEEP_DB && b.q as f32 == SWEEP_Q);
        // A retaken insert ends the sweep even when it is set alike: it is not the one swept.
        if moved || !parked || solo != swept {
            sw.active = false;
            if !moved && solo == swept {
                restore = Some(sw.solo);
            }
        }
    }
    if let Some(v) = restore {
        let p = json!({"track": cx.tid.0, "slot": cx.slot, "params": {"solo": v}});
        let r = match app.engine.merge_key().map(str::to_owned) {
            Some(key) => app.engine.execute_merged("mix.insert_params", &p, &key),
            None => app.engine.execute("mix.insert_params", &p),
        };
        if let Err(e) = r {
            app.ui.status = e.to_string();
        }
    }

    let p = ui.painter_at(ed);
    p.rect_filled(ed, CornerRadius::ZERO, c.ground);
    top_bar(app, ui, &cx, &mut st, bar);
    graph::paint(ui, &cx, &mut st);
    graph::interact(app, ui, &cx, &mut st);
    if let Some(slot) = st.selected
        && let Some(b) = cx.band(slot)
    {
        card::band_card(app, ui, &cx, &mut st, b);
    }
    overlays(ui, &cx, &st, ed);
    p.rect_stroke(ed, CornerRadius::ZERO, Stroke::new(1.0, c.border), StrokeKind::Inside);

    // A wheel run on a node ends once the wheel rests.
    let now = ui.input(|i| i.time);
    if let Some((band, at)) = st.wheel
        && now - at > WHEEL_PAUSE
    {
        // Only the wheel's own step ends here: a drag begun since keeps its merge.
        if app.engine.merge_key() == Some(merge_key(&cx, &wheel_key(&st, band)).as_str()) {
            end_gesture(app);
        }
        st.wheel = None;
        st.wheel_run += 1;
        st.wheel_rest = 0.0;
    }
    app.keep_merge |= st.wheel.is_some();
    if let Some((_, at)) = st.message.as_mut().filter(|(_, at)| *at == 0.0) {
        *at = now.max(1e-6);
    }
    if st.message.as_ref().is_some_and(|(_, at)| now - at > 2.5) {
        st.message = None;
    }
    if st.message.is_some() || st.wheel.is_some() {
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| d.insert_temp(id, st));
}

// ---------------------------------------------------------------- the top bar
fn top_bar(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, st: &mut Editor, bar: Rect) {
    let c = cx.c;
    let p = ui.painter_at(bar);
    crate::widgets::vgradient(&p, bar, c.bar[0], c.bar[1]);
    p.line_segment([pos2(bar.left(), bar.top() + 0.5), pos2(bar.right(), bar.top() + 0.5)], Stroke::new(1.0, c.bar_edge[0]));
    p.line_segment([pos2(bar.left(), bar.bottom() - 0.5), pos2(bar.right(), bar.bottom() - 0.5)], Stroke::new(1.0, c.bar_edge[1]));

    let row = Rect::from_min_max(
        pos2(bar.left() + PAD_X, bar.top() + (TOP_BAR_H - BTN_H) * 0.5),
        pos2(bar.right() - PAD_X, bar.bottom() - (TOP_BAR_H - BTN_H) * 0.5),
    );
    let mut x = row.left();
    let mut take = |w: f32| {
        let r = Rect::from_min_size(pos2(x, row.top()), vec2(w, BTN_H));
        x += w;
        r
    };

    // The title: "CLEAN" plain, "Q" in the accent.
    let g1 = p.layout_no_wrap("CLEAN".into(), bold(13.0), c.text_bright);
    let w1 = g1.size().x;
    let title = take(w1 + p.layout_no_wrap("Q".into(), bold(13.0), c.accent).size().x + 14.0);
    p.galley(pos2(title.left(), title.center().y - g1.size().y * 0.5), g1, c.text_bright);
    p.text(pos2(title.left() + w1 + 1.0, title.center().y), Align2::LEFT_CENTER, "Q", bold(13.0), c.accent);

    let add_label = format!("+ {}", tr("Band"));
    let add = take(widgets::pref_w(ui, &add_label, 18.0));
    if button(ui, add, &c, Btn::new(&add_label).name(&format!("{add_label}, {}", tr("add a band")))).clicked() {
        add_band(app, cx, st, q::TYPE_BELL, 1000.0, 0.0);
    }
    take(BTN_GAP);
    let (ur, rr) = (take(26.0), take(26.0));
    let u = button(ui, ur, &c, Btn::new("").edge(widgets::Edge::Left).name(tr("Undo")));
    glyphs::turn_arrow(ui.painter(), ur, false, widgets::ink(&c, &u, false));
    if u.clicked() {
        end_gesture(app);
        app.engine.undo();
    }
    let r = button(ui, rr, &c, Btn::new("").edge(widgets::Edge::Right).name(tr("Redo")));
    glyphs::turn_arrow(ui.painter(), rr, true, widgets::ink(&c, &r, false));
    if r.clicked() {
        end_gesture(app);
        app.engine.redo();
    }
    take(BTN_GAP);
    let (ab, abc) = (take(28.0), take(38.0));
    ab_buttons(app, ui, cx, st, ab, abc);

    // The right-hand end, laid out from the right.
    let mut right = row.right();
    let mut take_r = |w: f32| {
        right -= w;
        Rect::from_min_size(pos2(right, row.top()), vec2(w, BTN_H))
    };
    let byp = cx.ins.bypass;
    let byp_r = take_r(widgets::pref_w(ui, "Byp", 18.0));
    if button(ui, byp_r, &c, Btn::new("Byp").on(byp).warn().name(tr("Byp, bypass"))).clicked() {
        end_gesture(app);
        if let Err(e) = app.engine.execute("mix.insert_bypass", &json!({"track": cx.tid.0, "slot": cx.slot, "value": !byp})) {
            app.ui.status = e.to_string();
        }
    }
    take_r(BTN_GAP);
    let inv = pv(cx.ins, "invert") > 0.5;
    let inv_r = take_r(28.0);
    if button(ui, inv_r, &c, Btn::new("\u{00D8}").on(inv).warn().name(tr("\u{00D8}, polarity invert"))).clicked() {
        params(app, cx, &[("invert", if inv { 0.0 } else { 1.0 })]);
    }
    take_r(BTN_GAP);
    let auto = pv(cx.ins, "auto_gain") > 0.5;
    let auto_r = take_r(widgets::pref_w(ui, "Auto", 18.0));
    if button(ui, auto_r, &c, Btn::new("Auto").on(auto).name(tr("Auto, auto gain"))).clicked() {
        params(app, cx, &[("auto_gain", if auto { 0.0 } else { 1.0 })]);
    }
    take_r(BTN_GAP);
    out_box(app, ui, cx, take_r(176.0));
}

/// A / B and A to B: the editor's two snapshots. The switch puts the other slot's parameters on
/// the insert as one undo step and keeps the ones it replaced.
fn ab_buttons(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, st: &mut Editor, ab: Rect, abr: Rect) {
    let c = cx.c;
    let label = if st.on_b { "B" } else { "A" };
    let name = format!("{label}, {}", tr("switch between A and B"));
    if button(ui, ab, &c, Btn::new(label).on(true).edge(widgets::Edge::Left).name(&name).key("ab")).clicked() {
        let current = snapshot(cx.ins);
        if let Some(other) = st.ab_other.take() {
            params_unrecorded(app, cx, &other);
        }
        st.ab_other = Some(current);
        st.on_b = !st.on_b;
    }
    let copy_name = if st.on_b { tr("B to A, copy to the other slot") } else { tr("A to B, copy to the other slot") };
    let resp = button(ui, abr, &c, Btn::new("").edge(widgets::Edge::Right).name(copy_name).key("ab-copy"));
    let ink = widgets::ink(&c, &resp, false);
    let ctr = abr.center();
    let p = ui.painter();
    let (from, to) = if st.on_b { ("B", "A") } else { ("A", "B") };
    p.text(ctr - vec2(9.0, 0.0), Align2::CENTER_CENTER, from, regular(11.0), ink);
    p.text(ctr + vec2(9.0, 0.0), Align2::CENTER_CENTER, to, regular(11.0), ink);
    p.line_segment([ctr - vec2(4.0, 0.0), ctr + vec2(3.5, 0.0)], Stroke::new(1.1, ink));
    p.add(egui::Shape::convex_polygon(vec![ctr + vec2(4.5, 0.0), ctr + vec2(1.5, -2.5), ctr + vec2(1.5, 2.5)], ink, Stroke::NONE));
    if resp.clicked() {
        st.ab_other = Some(snapshot(cx.ins));
        let m = if st.on_b { tr("B copied to the other slot") } else { tr("A copied to the other slot") };
        st.message = Some((m.to_string(), 0.0));
    }
}

/// The Out box: the output gain's slider and read-out. A drag is one undo step.
fn out_box(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, r: Rect) {
    let c = cx.c;
    let p = ui.painter().clone();
    p.rect_filled(r, CornerRadius::same(5), c.panel);
    p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, c.border), StrokeKind::Inside);
    let inner = r.shrink2(vec2(6.0, 0.0));
    p.text(pos2(inner.left(), inner.center().y), Align2::LEFT_CENTER, "OUT", regular(10.0), c.text_faint);
    let db = f64::from(pv(cx.ins, "output_gain"));
    let sl = Rect::from_min_max(pos2(inner.left() + 26.0, inner.center().y - 8.0), pos2(inner.right() - 50.0, inner.center().y + 8.0));
    let out = widgets::h_slider(ui, sl, &c, "OUT", ((db + 24.0) / 48.0) as f32, 0.5, &format_gain(db));
    let shown = out.prop.map_or(db, |pr| (f64::from(pr) * 48.0 - 24.0).clamp(-24.0, 24.0));
    p.text(pos2(inner.right(), inner.center().y), Align2::RIGHT_CENTER, format_gain((shown * 10.0).round() / 10.0), regular(11.0), c.text_bright);
    if out.started {
        end_gesture(app);
    }
    if let Some(pr) = out.prop {
        let d = ((f64::from(pr) * 48.0 - 24.0) * 10.0).round() / 10.0;
        if out.dragging {
            params_merged(app, cx, &[("output_gain", d as f32)], "out");
        } else {
            params(app, cx, &[("output_gain", d as f32)]);
        }
    }
    if out.ended {
        end_gesture(app);
    }
}

// ---------------------------------------------------------------- over everything
fn overlays(ui: &Ui, cx: &Cx, st: &Editor, ed: Rect) {
    let c = cx.c;
    let ga = cx.graph;
    let fg = ui
        .ctx()
        .layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique(("cleanq-over", cx.tid.0, cx.slot))))
        .with_clip_rect(ed.intersect(ui.clip_rect()));
    if let Some((kind, at)) = st.shortcut {
        let over = ga.contains(at);
        let col = if over { cx.band_colour(cx.first_free().unwrap_or(0)) } else { c.text_faint };
        if over {
            fg.line_segment([pos2(at.x.round(), ga.top()), pos2(at.x.round(), ga.bottom())], Stroke::new(1.0, al(col, 0.35)));
            fg.text(pos2(at.x, at.y + 23.0), Align2::CENTER_CENTER, format_freq(cx.geo.xf(at.x)), regular(10.0), col);
        }
        let ghost = Rect::from_min_size(pos2(at.x - 17.0, at.y - 13.0), vec2(34.0, 26.0));
        fg.rect_filled(ghost, CornerRadius::same(5), al(c.card, 0.92));
        fg.rect_stroke(ghost.shrink(0.5), CornerRadius::same(5), Stroke::new(1.0, al(col, if over { 0.9 } else { 0.4 })), StrokeKind::Middle);
        glyphs::draw_type(&fg, kind, ghost.shrink2(vec2(5.0, 6.0)), al(col, if over { 1.0 } else { 0.5 }));
        if cx.first_free().is_none() {
            fg.text(pos2(at.x, at.y - 23.0), Align2::CENTER_CENTER, tr("All 24 bands are in use"), regular(10.0), c.warn);
        }
    }
    if let Some((m, _)) = &st.message {
        let g = fg.layout_no_wrap(m.clone(), regular(11.0), c.text_bright);
        let b = Rect::from_center_size(pos2(ga.center().x, ga.top() + 44.0), g.size() + vec2(16.0, 8.0));
        fg.rect_filled(b, CornerRadius::same(4), al(c.card, 0.95));
        fg.rect_stroke(b, CornerRadius::same(4), Stroke::new(1.0, c.border), StrokeKind::Inside);
        fg.galley(b.min + vec2(8.0, 4.0), g, c.text_bright);
        // Focus stays where it was, so the message is also said: a polite live region.
        let id = ui.interact(b, ui.scope_id().with("cleanq-message"), Sense::hover()).id;
        let said = m.clone();
        let _ = ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(egui::accesskit::Role::Status);
            node.set_live(egui::accesskit::Live::Polite);
            node.set_label(said);
        });
    }
}
