//! A tour of the window, given by the person's agent (`ui.tour.*`): it points at one element at a time and explains it
//! on a card beside it, and the person goes on, goes back, asks or stops. The agent names an element as a screen reader
//! would: every control already has a name and a place in the accessibility tree, so nothing here knows the window's parts.
//!
//! The window stays usable: only the card's buttons move the tour. What the agent wrote is shown as plain text, under a
//! line that says whose words they are.

use crate::localization::text as tr;
use crate::state::MainWindow;
use crate::theme::Tokens;
use crate::{SoundApp, localized_format};
use egui::accesskit::{Live, NodeId, Role};
use egui::{Align2, Color32, Id, Pos2, Rect, Stroke, StrokeKind, Vec2, vec2};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::time::Duration;
use web_time::Instant;

/// Trees read before a request is answered: the first can be of a window that is still opening.
const SETTLE: u32 = 4;
/// How long a request waits for the window to be drawn.
const DRAW_TIMEOUT: Duration = Duration::from_secs(8);
/// The longest `ui.tour.state` waits for the person: the agents channel gives up on a request after 60 seconds, which began
/// before the app got it.
const MAX_WAIT: f64 = 50.0;
/// How long an agent that asks nothing still counts as there: between two calls it reads, thinks and writes.
const SILENCE: Duration = Duration::from_secs(20);
/// The same once it has the person's answer, which can take looking things up.
const ANSWERING: Duration = Duration::from_secs(90);
/// How long the frame around a new element moves.
const PULSE: f64 = 4.0;
const STOPPED: &str = "the person stopped the tour";
const MAX_TEXT: usize = 600;
const MAX_QUESTION: usize = 500;
const CARD_WIDTH: f32 = 320.0;
const GAP: f32 = 14.0;
/// The height of the card without its text, with room around it.
const BUTTONS: f32 = 240.0;

/// Something on screen that has a name.
#[derive(Clone)]
struct Element {
    node: NodeId,
    name: String,
    role: Role,
    rect: Rect,
}

/// Keeps the names and places of what the last pass of the main window drew, while a tour needs them.
#[derive(Default)]
struct ReadTree {
    on: bool,
    /// The window of the pass that is ending. By the time its output is there, egui names the window around it.
    of: Option<egui::ViewportId>,
    passes: u32,
    elements: Vec<Element>,
}

impl egui::Plugin for ReadTree {
    fn debug_name(&self) -> &'static str {
        "agent_tour"
    }
    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        self.of = Some(ui.ctx().viewport_id());
    }
    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        if !self.on || self.of != Some(egui::ViewportId::ROOT) {
            return;
        }
        let Some(update) = &output.platform_output.accesskit_update else { return };
        self.passes = self.passes.wrapping_add(1);
        self.elements.clear();
        // What a scroll area hides of a control is not on screen, though its node has all of its bounds.
        let visible: HashMap<NodeId, Rect> = ctx.viewport(|v| {
            let widgets = v.prev_pass.widgets.layers().flat_map(|(_, widgets)| widgets);
            widgets.map(|w| (w.id.accesskit_id(), w.interact_rect)).collect()
        });
        // (the lines inside a text are nodes too, with the same words as the text they are part of)
        self.elements.extend(update.nodes.iter().filter(|(_, node)| node.role() != Role::TextRun).filter_map(|(id, node)| {
            let name = node.label().or_else(|| node.value()).map(str::trim).filter(|name| !name.is_empty())?;
            let b = node.bounds()?;
            let rect = Rect::from_min_max(Pos2::new(b.x0 as f32, b.y0 as f32), Pos2::new(b.x1 as f32, b.y1 as f32));
            let rect = visible.get(id).map_or(rect, |part| rect.intersect(*part));
            rect.is_positive().then(|| Element { node: *id, name: name.to_owned(), role: node.role(), rect })
        }));
    }
}

/// What the agent points at, and what it says there.
#[derive(Clone)]
struct Step {
    target: String,
    role: Option<String>,
    near: Option<String>,
    title: String,
    text: String,
    action: Option<String>,
    /// Its number, and of how many.
    number: Option<(u64, u64)>,
    /// The element it found.
    found: Option<Element>,
    /// Where its element was found.
    window: MainWindow,
    /// The layers that were up then: a dialog can hold the element.
    layers: Vec<egui::LayerId>,
    since: f64,
}

impl Step {
    fn is_first(&self) -> bool {
        self.number.is_none_or(|(n, _)| n <= 1)
    }
    fn is_last(&self) -> bool {
        self.number.is_some_and(|(n, of)| n >= of)
    }
}

enum Ask {
    Show(Box<Step>),
    List(String),
}

/// A request that is answered once the window was drawn.
struct Waiting {
    ask: Ask,
    reply: Sender<Value>,
    from: u32,
    until: Instant,
}

/// What the person did on the card.
#[derive(Clone, PartialEq, Eq)]
enum Answer {
    Next,
    Previous,
    /// Next on the last step.
    Done,
    Stop,
    Question(String),
}

#[derive(Default)]
pub(crate) struct Tour {
    step: Option<Step>,
    /// Counts the steps: a new one is announced, and placed afresh.
    serial: u64,
    answer: Option<Answer>,
    /// The person stopped the tour, and the agent wasn't told yet.
    stopped: bool,
    /// The person clicked the element.
    tried: bool,
    /// The agent was given the answer.
    told: bool,
    /// When the agent last asked something of the tour, or stopped waiting for the person.
    heard: Option<Instant>,
    waiting: Vec<Waiting>,
    /// A `ui.tour.state` that waits for an answer.
    listener: Option<(Sender<Value>, Instant)>,
    draft: String,
    /// Where the person put the card, and which place beside the element it has otherwise.
    moved: Option<Pos2>,
    place: usize,
    size: Vec2,
    /// The height its text has.
    page: f32,
    /// What was up when the card got its place: it makes room for what opens after.
    settled: Vec<egui::LayerId>,
    /// The person went on from the keyboard: the next card's button gets the focus.
    focus: bool,
    /// Enter was pressed in the question field in this pass ([`take_enter`]).
    entered: bool,
    /// The card's own nodes, which are no part of what can be pointed at.
    own: Vec<NodeId>,
}

impl Tour {
    fn state(&self) -> Value {
        let (answer, question) = match &self.answer {
            None => (None, None),
            Some(Answer::Next) => (Some("next"), None),
            Some(Answer::Previous) => (Some("previous"), None),
            Some(Answer::Done) => (Some("done"), None),
            Some(Answer::Stop) => (Some("stop"), None),
            Some(Answer::Question(q)) => (Some("question"), Some(q)),
        };
        json!({"showing": self.step.is_some(), "answer": answer, "question": question, "tried": self.tried})
    }

    /// Tells a waiting `ui.tour.state` how things are now.
    fn tell(&mut self) {
        if let Some((reply, _)) = self.listener.take() {
            // (one that gave up waiting wasn't told)
            let told = reply.send(json!({"ok": true, "result": self.state()})).is_ok();
            self.stopped &= !told;
            self.told = told && self.answer.is_some();
        }
    }

    /// Until when the agent counts as there. `None`: it waits for the person now. The app can't see more of it: a
    /// connection says nothing about whether the agent still has its turn.
    fn there_until(&self) -> Option<Instant> {
        let patience = if self.told { ANSWERING } else { SILENCE };
        self.listener.is_none().then(|| self.heard.map(|at| at + patience)).flatten()
    }

    fn give(&mut self, answer: Answer) {
        if matches!(answer, Answer::Stop | Answer::Done) {
            (self.step, self.focus) = (None, false);
            self.draft.clear();
            self.stopped = answer == Answer::Stop;
            self.drop_queued();
        }
        self.answer = Some(answer);
        self.tell();
    }

    /// Refuses the steps that wait to be shown: the tour has ended.
    fn drop_queued(&mut self) {
        let told = self.waiting.extract_if(.., |w| matches!(w.ask, Ask::Show(_)));
        let told = told
            .map(|w| w.reply.send(json!({"ok": false, "error": if self.stopped { STOPPED } else { "the tour has ended" }})))
            .filter(Result::is_ok)
            .count();
        self.stopped &= told == 0;
    }
}

/// Starts or stops reading the tree. AccessKit itself stays on once a tour needed it: a screen reader that started
/// meanwhile turned on the same switch, and would go silent.
fn read_tree(ctx: &egui::Context, on: bool) {
    let tree = ctx.plugin_or_default::<ReadTree>();
    let mut tree = tree.lock();
    if !on {
        tree.elements = Vec::new();
    }
    tree.on = on;
    drop(tree);
    if on {
        ctx.enable_accesskit();
    }
}

fn field(p: &Value, key: &str) -> Option<String> {
    p.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(MAX_TEXT).collect())
}

/// Answers a `ui.tour.*` request. `None`: the reply follows, once the window was drawn or the person answered.
pub(crate) fn handle(app: &mut SoundApp, ctx: &egui::Context, method: &str, p: &Value, reply: &Sender<Value>) -> Option<Result<Value, String>> {
    let now = app.clock_now();
    app.tour.heard = Some(now);
    if method == "ui.tour.state" {
        let wait = p.get("wait").and_then(Value::as_f64).filter(|w| w.is_finite()).unwrap_or(0.0).clamp(0.0, MAX_WAIT);
        if wait == 0.0 || app.tour.answer.is_some() || app.tour.step.is_none() {
            app.tour.stopped = false;
            app.tour.told = app.tour.answer.is_some();
            return Some(Ok(app.tour.state()));
        }
        app.tour.tell();
        app.tour.listener = Some((reply.clone(), now + Duration::from_secs_f64(wait)));
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
        return None;
    }
    if method == "ui.tour.show" && p.get("clear").and_then(Value::as_bool) == Some(true) {
        (app.tour.step, app.tour.focus) = (None, false);
        app.tour.draft.clear();
        // (a Stop the agent doesn't know of is still to be told)
        if !app.tour.stopped {
            app.tour.answer = None;
            app.tour.drop_queued();
        }
        app.tour.tell();
        ctx.request_repaint();
        return Some(Ok(json!({})));
    }
    let ask = if method == "ui.tour.targets" {
        Ask::List(field(p, "filter").unwrap_or_default().to_lowercase())
    } else {
        let Some(target) = field(p, "target") else {
            return Some(Err("`target` required: the name of what to point at, as ui.tour.targets gives it".into()));
        };
        if std::mem::take(&mut app.tour.stopped) {
            return Some(Err(STOPPED.into()));
        }
        let number = |key: &str| p.get(key).and_then(Value::as_u64);
        Ask::Show(Box::new(Step {
            target,
            role: field(p, "role"),
            near: field(p, "near"),
            title: field(p, "title").unwrap_or_default(),
            text: field(p, "text").unwrap_or_default(),
            action: field(p, "action"),
            number: number("step").zip(number("steps")),
            found: None,
            window: window(app),
            layers: Vec::new(),
            since: 0.0,
        }))
    };
    read_tree(ctx, true);
    let from = ctx.plugin::<ReadTree>().lock().passes;
    app.tour.waiting.push(Waiting { ask, reply: reply.clone(), from, until: now + DRAW_TIMEOUT });
    ctx.request_repaint();
    None
}

/// Answers what waited too long: a hidden window is not drawn, and the person may not answer.
pub(crate) fn expire(app: &mut SoundApp) {
    let now = app.clock_now();
    app.tour.waiting.retain(|w| {
        if now < w.until {
            return true;
        }
        let _ = w.reply.send(json!({"ok": false, "error": "the window was not drawn: it may be hidden or minimized"}));
        false
    });
    if app.tour.listener.as_ref().is_some_and(|(_, until)| now >= *until) {
        app.tour.heard = Some(now);
        app.tour.tell();
    }
}

/// How well an element's name fits the one asked for: the lower the better.
fn fit(name: &str, wanted: &str) -> Option<u8> {
    let (name, wanted) = (name.to_lowercase(), wanted.to_lowercase());
    match () {
        () if name == wanted => Some(0),
        () if name.starts_with(&wanted) => Some(1),
        () if name.contains(&wanted) => Some(2),
        () => None,
    }
}

/// The element a step means: the one whose name fits best, and of equal ones the one closest to `near`. `Err`: the name
/// that nothing has.
fn find<'a>(elements: &[&'a Element], step: &Step) -> Result<&'a Element, String> {
    let place = |name: &String| {
        let fits = elements.iter().filter_map(|e| Some((fit(&e.name, name)?, e.rect)));
        fits.min_by_key(|(fit, _)| *fit).map(|(_, rect)| rect).ok_or_else(|| name.clone())
    };
    let near = step.near.as_ref().map(place).transpose()?;
    let away = |e: &Element| near.map_or(0.0, |rect| rect.distance_to_pos(e.rect.center()));
    let of_role = |e: &&&Element| step.role.as_ref().is_none_or(|role| format!("{:?}", e.role).eq_ignore_ascii_case(role));
    let fits = elements.iter().filter(of_role).filter_map(|e| Some((fit(&e.name, &step.target)?, *e)));
    fits.min_by(|(a, x), (b, y)| a.cmp(b).then(away(x).total_cmp(&away(y)))).map(|(_, e)| e).ok_or_else(|| step.target.clone())
}

/// The element a step found, where it is now. It is never looked up by name again: with its own track scrolled away, the
/// step would move on to the same button of another. (Its name can change as it is used.)
fn follow<'a>(elements: &[&'a Element], step: &Step) -> Option<&'a Element> {
    let found = step.found.as_ref()?;
    elements.iter().find(|e| e.node == found.node && e.role == found.role).copied()
}

fn told(e: &Element) -> Value {
    let (min, max) = (e.rect.min.round(), e.rect.max.round());
    json!({"name": e.name, "role": format!("{:?}", e.role), "rect": [min.x, min.y, max.x, max.y]})
}

/// Draws the tour, after everything else, and answers the requests that waited for it.
pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    if app.tour.step.is_none() && app.tour.waiting.is_empty() {
        if ctx.plugin_opt::<ReadTree>().is_some_and(|tree| tree.lock().on) {
            read_tree(ctx, false);
        }
        return;
    }
    // (again each pass: a screen reader that stops turns the tree off)
    read_tree(ctx, true);
    let (elements, passes) = {
        let tree = ctx.plugin::<ReadTree>();
        let tree = tree.lock();
        (tree.elements.clone(), tree.passes)
    };
    let screen = ctx.content_rect();
    let seen: Vec<&Element> = elements.iter().filter(|e| screen.intersect(e.rect).is_positive() && !app.tour.own.contains(&e.node)).collect();
    for w in std::mem::take(&mut app.tour.waiting) {
        if passes.wrapping_sub(w.from) < SETTLE {
            app.tour.waiting.push(w);
            ctx.request_repaint();
            continue;
        }
        let answer = match w.ask {
            Ask::List(filter) => {
                let named = seen.iter().filter(|e| e.name.to_lowercase().contains(&filter));
                json!({"ok": true, "result": named.map(|e| told(e)).collect::<Vec<_>>()})
            }
            Ask::Show(mut step) => match find(&seen, &step) {
                Ok(e) => {
                    step.found = Some((*e).clone());
                    (step.window, step.since) = (window(app), ctx.input(|i| i.time));
                    step.layers = layers(ctx);
                    let step_layers = step.layers.clone();
                    let tour = &mut app.tour;
                    (tour.step, tour.answer, tour.tried, tour.told) = (Some(*step), None, false, false);
                    (tour.moved, tour.place) = (None, 0);
                    // (a menu that is still open is to be read; a dialog is where the agent points)
                    let menu = crate::framework::any_popup_open(ctx);
                    tour.settled = step_layers.into_iter().filter(|layer| !menu || layer.order != egui::Order::Foreground).collect();
                    tour.serial += 1;
                    json!({"ok": true, "result": told(e)})
                }
                Err(name) => json!({"ok": false, "error": format!("nothing called `{name}` is on screen; ui.tour.targets lists what is")}),
            },
        };
        let _ = w.reply.send(answer);
    }
    let up = layers(ctx);
    app.tour.settled.retain(|layer| up.contains(layer));
    let Some(step) = &mut app.tour.step else { return };
    // (one that closed and opens again is new)
    step.layers.retain(|layer| up.contains(layer));
    let step = step.clone();
    // Nothing is pointed at while its element is out of sight: in the other window, scrolled away or closed.
    let here = (window(app) == step.window).then(|| follow(&seen, &step)).flatten();
    let hole = here.map(|e| e.rect.expand(5.0).intersect(screen));
    // A menu or a dialog the person opened is there to be read.
    let opened = crate::framework::any_popup_open(ctx) || up.iter().any(|layer| !step.layers.contains(layer));
    if let Some(hole) = hole.filter(|_| !opened) {
        spotlight(ctx, screen, hole, if crate::panels::extra_windows::reduce_motion(app) { PULSE } else { ctx.input(|i| i.time) - step.since });
    }
    let clicked = ctx.input(|i| i.pointer.primary_clicked().then(|| i.pointer.interact_pos()).flatten());
    // (not in the card, or in a dialog or menu that opened over the element)
    let over = |layer: egui::LayerId| layer == card_layer() || up.contains(&layer) && !step.layers.contains(&layer);
    if clicked.zip(hole).is_some_and(|(at, hole)| hole.contains(at) && !ctx.layer_id_at(at).is_some_and(over)) {
        app.tour.tried = true;
    }
    card(app, ctx, screen, hole, &step);
}

/// What the main window draws: always Edit while the Mix has a window of its own.
fn window(app: &SoundApp) -> MainWindow {
    if app.ui.mix_separate { MainWindow::Edit } else { app.ui.window }
}

/// Dims the window but for the element, which looks and works as always.
fn spotlight(ctx: &egui::Context, screen: Rect, hole: Rect, age: f64) {
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::NULL.with("agent_tour_dim")));
    let dim = Color32::from_black_alpha(150);
    for part in [
        Rect::from_min_max(screen.min, Pos2::new(screen.max.x, hole.min.y)),
        Rect::from_min_max(Pos2::new(screen.min.x, hole.max.y), screen.max),
        Rect::from_min_max(Pos2::new(screen.min.x, hole.min.y), Pos2::new(hole.min.x, hole.max.y)),
        Rect::from_min_max(Pos2::new(hole.max.x, hole.min.y), Pos2::new(screen.max.x, hole.max.y)),
    ] {
        painter.rect_filled(part, 0.0, dim);
    }
    let accent = Tokens::current().accent;
    painter.rect_stroke(hole, 5.0, Stroke::new(2.5, accent), StrokeKind::Outside);
    if age < PULSE {
        let out = (age * 3.0).sin() as f32 * 0.5 + 0.5;
        painter.rect_stroke(hole.expand(2.0 + 5.0 * out), 8.0, Stroke::new(2.0, accent.gamma_multiply(0.6 * (1.0 - out))), StrokeKind::Outside);
        ctx.request_repaint_after(Duration::from_millis(33));
    }
}

/// The places for a card of this size, the best first: beside the element where there is room, then the corners.
fn places(screen: Rect, hole: Option<Rect>, size: Vec2) -> Vec<Pos2> {
    let inside = screen.shrink(GAP);
    let corners = [Align2::CENTER_BOTTOM, Align2::RIGHT_BOTTOM, Align2::LEFT_BOTTOM, Align2::LEFT_TOP, Align2::RIGHT_TOP];
    let mut all = Vec::new();
    if let Some(h) = hole {
        let x = (h.center().x - size.x / 2.0).min(inside.max.x - size.x).max(inside.min.x);
        let y = (h.center().y - size.y / 2.0).min(inside.max.y - size.y).max(inside.min.y);
        all.extend([
            Pos2::new(x, h.max.y + GAP),
            Pos2::new(x, h.min.y - GAP - size.y),
            Pos2::new(h.max.x + GAP, y),
            Pos2::new(h.min.x - GAP - size.x, y),
        ]);
        all.retain(|&at| screen.contains_rect(Rect::from_min_size(at, size)));
    }
    all.extend(corners.map(|corner| corner.align_size_within_rect(size, inside).min));
    // A corner that would hide the element comes last.
    let hides = |at: &Pos2| hole.is_some_and(|h| h.intersects(Rect::from_min_size(*at, size)));
    all.sort_by_key(hides);
    all
}

fn question_id() -> Id {
    Id::NULL.with("agent_tour_question")
}

/// Takes Enter for the question field while it has the keyboard: a dialog that is open beside the card would take it for
/// its default button. Called before the dialogs read the keys.
pub(crate) fn take_enter(app: &mut SoundApp, ctx: &egui::Context) {
    let asking = app.tour.step.is_some() && ctx.memory(|m| m.focused()) == Some(question_id());
    app.tour.entered = asking && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
}

/// What is up over the window: menus, dialogs and the like, without tooltips and the tour's card.
fn layers(ctx: &egui::Context) -> Vec<egui::LayerId> {
    let over = |layer: &egui::LayerId| matches!(layer.order, egui::Order::Middle | egui::Order::Foreground);
    ctx.memory(|m| m.areas().visible_layer_ids().into_iter().filter(over).collect())
}

fn card_layer() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Tooltip, Id::NULL.with("agent_tour_card"))
}

fn card(app: &mut SoundApp, ctx: &egui::Context, screen: Rect, hole: Option<Rect>, step: &Step) {
    let t = Tokens::current();
    let size = if app.tour.size == Vec2::ZERO { vec2(CARD_WIDTH + 32.0, 180.0) } else { app.tour.size };
    let places = places(screen, hole, size);
    // What the person opened is to be read: the card goes where it doesn't cover it, and stays there for this step. One
    // they put somewhere themselves comes back after it.
    let up = layers(ctx);
    let new = up.iter().filter(|layer| !app.tour.settled.contains(layer));
    let opened: Vec<Rect> = ctx.memory(|m| new.filter_map(|layer| m.area_rect(layer.id)).collect());
    let covers = |at: &Pos2| opened.iter().any(|rect| rect.intersects(Rect::from_min_size(*at, size)));
    let mut at = app.tour.moved.or_else(|| places.get(app.tour.place % places.len().max(1)).copied()).unwrap_or(screen.min);
    if covers(&at)
        && let Some(free) = places.iter().position(|at| !covers(at))
    {
        at = places[free];
        if app.tour.moved.is_none() {
            app.tour.place = free;
        }
    }
    let waits = app.tour.answer.is_some();
    let now = app.clock_now();
    let there = app.tour.there_until().is_none_or(|until| {
        let left = until.saturating_duration_since(now);
        if !left.is_zero() {
            ctx.request_repaint_after(left);
        }
        !left.is_zero()
    });
    // (a question that is being typed is not taken away)
    let asks = there || !app.tour.draft.is_empty() || ctx.memory(|m| m.focused()) == Some(question_id());
    let mut answer = None;
    let own = RefCell::new(Vec::new());
    let mut back = false;
    let area = egui::Area::new(card_layer().id).order(egui::Order::Tooltip).current_pos(at).movable(true).constrain_to(screen);
    let shown = area.show(ctx, |ui| {
        let frame = egui::Frame::new().fill(t.panel_bg).stroke(Stroke::new(1.0, t.accent)).corner_radius(8.0).inner_margin(egui::Margin::same(16));
        frame.shadow(egui::Shadow { offset: [0, 4], blur: 18, spread: 2, color: Color32::from_black_alpha(140) }).show(ui, |ui| {
            ui.set_width(CARD_WIDTH);
            let keep = |r: &egui::Response| own.borrow_mut().push(r.id.accesskit_id());
            let say = |ui: &mut egui::Ui, text: egui::RichText| keep(&ui.add(egui::Label::new(text).wrap()));
            let whose = match step.number {
                Some((n, of)) => localized_format!("From your agent · {step} of {steps}", step = n, steps = of),
                None => tr("From your agent").to_owned(),
            };
            say(ui, egui::RichText::new(&whose).color(t.text_dim).size(11.0));
            // A long text scrolls, so that the buttons below it stay on screen.
            let body = egui::ScrollArea::vertical().id_salt(app.tour.serial).max_height((screen.height() - BUTTONS).max(64.0));
            let by_key = ui.unique_id().with("agent_tour_text");
            let page = (app.tour.page * 0.9).max(24.0);
            let body = body.show(ui, |ui| {
                if ui.memory(|m| m.has_focus(by_key)) {
                    let keys = [(egui::Key::ArrowDown, -24.0), (egui::Key::ArrowUp, 24.0), (egui::Key::PageDown, -page), (egui::Key::PageUp, page)];
                    let by: f32 =
                        ui.input_mut(|i| keys.iter().map(|(key, by)| i.count_and_consume_key(egui::Modifiers::NONE, *key) as f32 * by).sum());
                    if by != 0.0 {
                        ui.scroll_with_delta_animation(vec2(0.0, by), egui::style::ScrollAnimation::none());
                    }
                }
                if !step.title.is_empty() {
                    say(ui, egui::RichText::new(&step.title).color(t.text).size(16.0).strong());
                    ui.add_space(4.0);
                }
                say(ui, egui::RichText::new(&step.text).color(t.text).size(13.0));
                if let Some(action) = &step.action {
                    ui.add_space(8.0);
                    say(ui, egui::RichText::new(format!("→ {action}")).color(t.text).size(13.0).strong());
                }
            });
            app.tour.page = body.inner_rect.height();
            if body.content_size.y > app.tour.page + 1.0 {
                // By keyboard too: it takes the focus, and then the arrows and the page keys.
                let r = ui.interact(body.inner_rect, by_key, egui::Sense::focusable_noninteractive());
                r.widget_info(|| egui::WidgetInfo::labeled(Role::ScrollView, true, tr("The text of this step")));
                keep(&r);
                crate::widgets::show_focus(ui.painter(), body.inner_rect.expand(4.0), &r);
                if r.has_focus() {
                    let filter = egui::EventFilter { vertical_arrows: true, ..Default::default() };
                    ui.memory_mut(|m| m.set_focus_lock_filter(r.id, filter));
                }
            }
            // Spoken as it appears, without taking the focus from what the person does.
            let live = ui.unique_id().with(("agent_tour_said", app.tour.serial));
            ctx.register_accesskit_parent(live, ui.unique_id());
            let _ = ctx.accesskit_node_builder(live, |node| {
                node.set_role(Role::Status);
                node.set_live(Live::Polite);
                let parts = [whose.as_str(), &step.title, &step.text, step.action.as_deref().unwrap_or_default()];
                node.set_label(parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(". "));
            });
            own.borrow_mut().push(live.accesskit_id());
            ui.add_space(8.0);
            let add = |ui: &mut egui::Ui, on: bool, button: egui::Button<'_>| {
                let r = ui.add_enabled(on, button.min_size(vec2(24.0, 24.0)));
                keep(&r);
                r
            };
            let button = |ui: &mut egui::Ui, on: bool, button: egui::Button<'_>| add(ui, on, button).clicked();
            let moved_out = app.ui.mix_separate && step.window == MainWindow::Mix;
            if window(app) != step.window && !moved_out {
                let name = match step.window {
                    MainWindow::Edit => tr("Back to the Edit window"),
                    MainWindow::Mix => tr("Back to the Mix window"),
                };
                back = button(ui, true, egui::Button::new(name));
                ui.add_space(8.0);
            } else if hole.is_none() {
                let why =
                    if moved_out { tr("It is in the Mix window, which is a window of its own now.") } else { tr("It isn't on screen right now.") };
                say(ui, egui::RichText::new(why).color(t.text_dim).size(12.0));
                ui.add_space(8.0);
            } else {
                // The controls below keep their ids, and with them the keyboard, when the line above comes or goes.
                ui.skip_ahead_auto_ids(1);
            }
            if waits || !asks {
                // What they chose or asked is kept: the agent gets it whenever it asks again.
                let line = match (waits, there) {
                    (true, true) => tr("Waiting for your agent…"),
                    (true, false) => {
                        tr("Your agent isn't answering. Ask it in your conversation to go on with the tour. What you chose here is kept for it.")
                    }
                    (false, _) => tr("Your agent isn't listening right now. You can ask your question in your conversation with it."),
                };
                let r = ui.add(egui::Label::new(egui::RichText::new(line).color(t.text_dim).size(12.0)).wrap());
                keep(&r);
                let _ = ctx.accesskit_node_builder(r.id, |node| node.set_live(Live::Polite));
            } else {
                ui.horizontal(|ui| {
                    let width = CARD_WIDTH - 56.0;
                    let edit = egui::TextEdit::singleline(&mut app.tour.draft)
                        .id(question_id())
                        .hint_text(tr("Ask about this…"))
                        .char_limit(MAX_QUESTION)
                        .min_size(vec2(0.0, 24.0))
                        .align(egui::Align2::LEFT_CENTER);
                    let r = ui.add(edit.desired_width(width));
                    keep(&r);
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tr("Ask about this…")));
                    let entered = std::mem::take(&mut app.tour.entered);
                    let question = app.tour.draft.trim().to_owned();
                    if (button(ui, !question.is_empty(), egui::Button::new(tr("Ask"))) || entered) && !question.is_empty() {
                        app.tour.draft.clear();
                        answer = Some(Answer::Question(question));
                    }
                });
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if button(ui, true, egui::Button::new(tr("Stop"))) {
                    answer = Some(Answer::Stop);
                }
                // What dragging the card does, without dragging.
                if button(ui, true, egui::Button::new(tr("Move"))) {
                    (app.tour.moved, app.tour.place, app.tour.settled) = (None, app.tour.place + 1, up.clone());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let next = if step.is_last() { tr("Done") } else { tr("Next") };
                    let next = add(ui, !waits, egui::Button::new(egui::RichText::new(next).color(t.text_on(t.accent_dark))).fill(t.accent_dark));
                    // (not from a field the person went to meanwhile)
                    if !waits && std::mem::take(&mut app.tour.focus) && ctx.memory(|m| m.focused()).is_none_or(|id| id == next.id) {
                        next.request_focus();
                    }
                    if next.clicked() {
                        (answer, app.tour.focus) = (Some(if step.is_last() { Answer::Done } else { Answer::Next }), next.has_focus());
                    }
                    if !step.is_first() {
                        let previous = add(ui, !waits, egui::Button::new(tr("Previous")));
                        if previous.clicked() {
                            (answer, app.tour.focus) = (Some(Answer::Previous), previous.has_focus());
                        }
                    }
                });
            });
        });
    });
    // A group with a name, so that someone who can't see it knows where they are, and can go there.
    shown.response.widget_info(|| egui::WidgetInfo::labeled(Role::Group, true, tr("Tour")));
    own.borrow_mut().push(shown.response.id.accesskit_id());
    app.tour.size = shown.response.rect.size();
    app.tour.own = own.into_inner();
    if shown.response.dragged() {
        (app.tour.moved, app.tour.settled) = (Some(shown.response.rect.min), up);
    }
    if back {
        let id = if step.window == MainWindow::Mix { "window.mix" } else { "window.edit" };
        crate::menus::invoke_menu(app, id, "");
    }
    if let Some(answer) = answer {
        if app.tour.listener.is_some() {
            app.tour.heard = Some(now);
        }
        app.tour.give(answer);
        ctx.request_repaint();
    }
}
