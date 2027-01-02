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
use std::sync::mpsc::Sender;
use std::time::Duration;
use web_time::Instant;

/// Trees read before a request is answered: the first can be of a window that is still opening.
const SETTLE: u32 = 4;
/// How long a request waits for the window to be drawn.
const DRAW_TIMEOUT: Duration = Duration::from_secs(8);
/// The longest `ui.tour.state` waits for the person.
const MAX_WAIT: f64 = 60.0;
/// How long the frame around a new element moves.
const PULSE: f64 = 4.0;
const MAX_TEXT: usize = 600;
const MAX_QUESTION: usize = 500;
const CARD_WIDTH: f32 = 320.0;
const GAP: f32 = 14.0;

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
    passes: u32,
    elements: Vec<Element>,
}

impl egui::Plugin for ReadTree {
    fn debug_name(&self) -> &'static str {
        "agent_tour"
    }
    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        if !self.on || ctx.viewport_id() != egui::ViewportId::ROOT {
            return;
        }
        let Some(update) = &output.platform_output.accesskit_update else { return };
        self.passes = self.passes.wrapping_add(1);
        self.elements.clear();
        // (the lines inside a text are nodes too, with the same words as the text they are part of)
        self.elements.extend(update.nodes.iter().filter(|(_, node)| node.role() != Role::TextRun).filter_map(|(id, node)| {
            let name = node.label().or_else(|| node.value()).map(str::trim).filter(|name| !name.is_empty())?;
            let b = node.bounds()?;
            let rect = Rect::from_min_max(Pos2::new(b.x0 as f32, b.y0 as f32), Pos2::new(b.x1 as f32, b.y1 as f32));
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
    /// Where its element was found.
    window: MainWindow,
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
    /// The person clicked the element.
    tried: bool,
    waiting: Vec<Waiting>,
    /// A `ui.tour.state` that waits for an answer.
    listener: Option<(Sender<Value>, Instant)>,
    draft: String,
    /// Where the person put the card, and which place beside the element it has otherwise.
    moved: Option<Pos2>,
    place: usize,
    size: Vec2,
    /// The person went on from the keyboard: the next card's button gets the focus.
    focus: bool,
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
            let _ = reply.send(json!({"ok": true, "result": self.state()}));
        }
    }

    fn give(&mut self, answer: Answer) {
        if matches!(answer, Answer::Stop | Answer::Done) {
            self.step = None;
        }
        self.answer = Some(answer);
        self.tell();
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
    if method == "ui.tour.state" {
        let wait = p.get("wait").and_then(Value::as_f64).filter(|w| w.is_finite()).unwrap_or(0.0).clamp(0.0, MAX_WAIT);
        if wait == 0.0 || app.tour.answer.is_some() || app.tour.step.is_none() {
            return Some(Ok(app.tour.state()));
        }
        app.tour.tell();
        app.tour.listener = Some((reply.clone(), now + Duration::from_secs_f64(wait)));
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
        return None;
    }
    if p.get("clear").and_then(Value::as_bool) == Some(true) {
        app.tour.step = None;
        app.tour.answer = None;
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
        let number = |key: &str| p.get(key).and_then(Value::as_u64);
        Ask::Show(Box::new(Step {
            target,
            role: field(p, "role"),
            near: field(p, "near"),
            title: field(p, "title").unwrap_or_default(),
            text: field(p, "text").unwrap_or_default(),
            action: field(p, "action"),
            number: number("step").zip(number("steps")),
            window: app.ui.window,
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

/// The element a step means: the one whose name fits best, and of equal ones the one closest to `near`.
fn find<'a>(elements: &[&'a Element], step: &Step) -> Option<&'a Element> {
    let near = step.near.as_ref().and_then(|name| {
        let fits = elements.iter().filter_map(|e| Some((fit(&e.name, name)?, e.rect)));
        fits.min_by_key(|(fit, _)| *fit).map(|(_, rect)| rect)
    });
    let away = |e: &Element| near.map_or(0.0, |rect| rect.distance_to_pos(e.rect.center()));
    let of_role = |e: &&&Element| step.role.as_ref().is_none_or(|role| format!("{:?}", e.role).eq_ignore_ascii_case(role));
    let fits = elements.iter().filter(of_role).filter_map(|e| Some((fit(&e.name, &step.target)?, *e)));
    fits.min_by(|(a, x), (b, y)| a.cmp(b).then(away(x).total_cmp(&away(y)))).map(|(_, e)| e)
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
                Some(e) => {
                    (step.window, step.since) = (app.ui.window, ctx.input(|i| i.time));
                    let tour = &mut app.tour;
                    (tour.step, tour.answer, tour.tried) = (Some(*step), None, false);
                    (tour.moved, tour.place) = (None, 0);
                    tour.serial += 1;
                    json!({"ok": true, "result": told(e)})
                }
                None => json!({"ok": false, "error": format!("nothing called `{}` is on screen; ui.tour.targets lists what is", step.target)}),
            },
        };
        let _ = w.reply.send(answer);
    }
    let Some(step) = app.tour.step.clone() else { return };
    // Nothing is pointed at while its element is out of sight: in the other window, scrolled away or closed.
    let hole = find(&seen, &step).map(|e| e.rect.expand(5.0).intersect(screen));
    // A menu the person opened is there to be read.
    if let Some(hole) = hole.filter(|_| !egui::Popup::is_any_open(ctx)) {
        spotlight(ctx, screen, hole, if crate::panels::extra_windows::reduce_motion(app) { PULSE } else { ctx.input(|i| i.time) - step.since });
    }
    let clicked = ctx.input(|i| i.pointer.primary_clicked().then(|| i.pointer.interact_pos()).flatten());
    if clicked.zip(hole).is_some_and(|(at, hole)| hole.contains(at)) && ctx.layer_id_at(clicked.unwrap_or_default()) != Some(card_layer()) {
        app.tour.tried = true;
    }
    card(app, ctx, screen, hole, &step);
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

/// Where the open menus are; none while no menu is open.
fn open_menus(ctx: &egui::Context) -> Vec<Rect> {
    if !egui::Popup::is_any_open(ctx) {
        return Vec::new();
    }
    ctx.memory(|m| {
        let layers = m.areas().visible_layer_ids();
        layers.iter().filter(|layer| layer.order == egui::Order::Foreground).filter_map(|layer| m.area_rect(layer.id)).collect()
    })
}

fn card_layer() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Tooltip, Id::NULL.with("agent_tour_card"))
}

fn card(app: &mut SoundApp, ctx: &egui::Context, screen: Rect, hole: Option<Rect>, step: &Step) {
    let t = Tokens::current();
    let size = if app.tour.size == Vec2::ZERO { vec2(CARD_WIDTH + 32.0, 180.0) } else { app.tour.size };
    let places = places(screen, hole, size);
    // A menu the person opened is to be read: the card goes where it doesn't cover it, and stays there for this step.
    let menus = open_menus(ctx);
    let covers = |at: &Pos2| menus.iter().any(|menu| menu.intersects(Rect::from_min_size(*at, size)));
    if app.tour.moved.is_none()
        && places.get(app.tour.place % places.len().max(1)).is_some_and(&covers)
        && let Some(free) = places.iter().position(|at| !covers(at))
    {
        app.tour.place = free;
    }
    let at = app.tour.moved.or_else(|| places.get(app.tour.place % places.len().max(1)).copied()).unwrap_or(screen.min);
    let waits = app.tour.answer.is_some();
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
            if !step.title.is_empty() {
                say(ui, egui::RichText::new(&step.title).color(t.text).size(16.0).strong());
                ui.add_space(4.0);
            }
            say(ui, egui::RichText::new(&step.text).color(t.text).size(13.0));
            if let Some(action) = &step.action {
                ui.add_space(8.0);
                say(ui, egui::RichText::new(format!("→ {action}")).color(t.text).size(13.0).strong());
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
            if app.ui.window != step.window {
                let name = match step.window {
                    MainWindow::Edit => tr("Back to the Edit window"),
                    MainWindow::Mix => tr("Back to the Mix window"),
                };
                back = button(ui, true, egui::Button::new(name));
                ui.add_space(8.0);
            } else if hole.is_none() {
                say(ui, egui::RichText::new(tr("It isn't on screen right now.")).color(t.text_dim).size(12.0));
                ui.add_space(8.0);
            }
            if waits {
                say(ui, egui::RichText::new(tr("Waiting for your agent…")).color(t.text_dim).size(12.0));
            } else {
                ui.horizontal(|ui| {
                    let width = CARD_WIDTH - 56.0;
                    let edit = egui::TextEdit::singleline(&mut app.tour.draft)
                        .hint_text(tr("Ask about this…"))
                        .char_limit(MAX_QUESTION)
                        .min_size(vec2(0.0, 24.0))
                        .align(egui::Align2::LEFT_CENTER);
                    let r = ui.add(edit.desired_width(width));
                    keep(&r);
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tr("Ask about this…")));
                    let entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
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
                    (app.tour.moved, app.tour.place) = (None, app.tour.place + 1);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let next = if step.is_last() { tr("Done") } else { tr("Next") };
                    let next = add(ui, !waits, egui::Button::new(egui::RichText::new(next).color(Color32::WHITE)).fill(t.accent_dark));
                    if !waits && std::mem::take(&mut app.tour.focus) {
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
    app.tour.size = shown.response.rect.size();
    app.tour.own = own.into_inner();
    if shown.response.dragged() {
        app.tour.moved = Some(shown.response.rect.min);
    }
    if back {
        let id = if step.window == MainWindow::Mix { "window.mix" } else { "window.edit" };
        crate::menus::invoke_menu(app, id, "");
    }
    if let Some(answer) = answer {
        app.tour.give(answer);
        ctx.request_repaint();
    }
}
