//! The scrolling insert list (UI Customization › Insert slots): a strip's inserts in one panel that scrolls, instead of
//! a section per five slots. The Mix window shows it as one column of rows, the Edit window as one or more columns.
//!
//! Slots scrolled out of view are laid out too, clipped away. So Tab and screen readers reach every slot of the chain,
//! and the list brings the slot that takes the focus into view.

use super::insert_slot;
use crate::SoundApp;
use crate::theme::Tokens;
use egui::{Rect, Ui, vec2};
use soundcraft_model::{INSERT_SLOTS, Track, TrackId};
use std::collections::HashMap;

/// How the Mix and Edit windows lay out a track's insert slots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsertLayout {
    #[default]
    Sections,
    List,
}

impl InsertLayout {
    pub const ALL: [Self; 2] = [Self::Sections, Self::List];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Sections => "In sections of five",
            Self::List => "In one scrolling list",
        }
    }

    /// The id `ui.insert_slots` takes.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Sections => "sections",
            Self::List => "list",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.id() == id)
    }
}

/// The slots the lists were last asked to bring into view, per track, each with the number of its request.
#[derive(Debug, Clone, Default)]
pub struct Reveals {
    /// The slot that took the focus this pass, and where its list shows it from the next one on.
    pub(super) focused: Option<(egui::Id, Rect)>,
    asked: u64,
    slots: HashMap<TrackId, (usize, u64)>,
}

impl Reveals {
    pub(crate) fn ask(&mut self, track: TrackId, slot: usize) {
        self.asked += 1;
        self.slots.insert(track, (slot, self.asked));
    }

    /// Another session is open, and its tracks can have the same ids. `asked` counts on.
    pub(crate) fn forget(&mut self) {
        self.focused = None;
        self.slots.clear();
    }
}

/// A list's place on screen: `cols` columns of `per` slots, all inside `area`.
pub(crate) struct ListPlace<'a> {
    pub area: Rect,
    pub cols: usize,
    pub per: usize,
    /// Where the slot in a column and a row goes, counted from the first one in view: negative before it.
    pub cell: &'a dyn Fn(isize, isize) -> Rect,
    /// Where the position bar goes when the chain is longer than the view.
    pub bar: Rect,
}

impl ListPlace<'_> {
    /// How many slots the list has for a chain whose last plugin is in slot `used - 1`: those in view, and further as
    /// many as the chain needs with one empty slot after it.
    fn slots(&self, used: usize) -> usize {
        let columns = (used + 1).min(INSERT_SLOTS).div_ceil(self.per).max(self.cols);
        let slots = if self.cols == 1 { (used + 1).max(self.per) } else { columns * self.per };
        slots.min(INSERT_SLOTS)
    }

    /// The first slot in view with the list scrolled to its end.
    fn last_first(&self, slots: usize) -> usize {
        if self.cols == 1 { slots.saturating_sub(self.per) } else { slots.div_ceil(self.per).saturating_sub(self.cols) * self.per }
    }

    /// How many slots one step scrolls: one, or a whole column where there are several.
    fn step(&self) -> usize {
        if self.cols == 1 { 1 } else { self.per }
    }

    /// The first slot in view that shows `slot` too, moved from `first` no further than needed.
    fn first_showing(&self, first: usize, slot: usize) -> usize {
        let step = self.step();
        let (at, in_view) = (slot / step, self.per * self.cols / step);
        (first / step).clamp((at + 1).saturating_sub(in_view), at) * step
    }
}

/// What a list keeps between frames.
#[derive(Debug, Clone, Default)]
struct ListState {
    first: usize,
    /// The part of a step the wheel has moved so far.
    carry: f32,
    /// The slot that had the focus, so it is brought into view once, and the wheel can leave it.
    focused: Option<egui::Id>,
    revealed: u64,
}

/// Which list the wheel or trackpad scrolls, one per window: the one that was under the pointer as the scrolling began.
/// So a swipe down the tracks that brings a list under the pointer goes on scrolling the tracks.
#[derive(Debug, Clone, Copy, Default)]
struct WheelOwner {
    /// The pass this was last worked out in.
    pass: u64,
    source: Option<egui::MouseWheelSource>,
    owner: Option<egui::Id>,
    /// The list under the pointer in the pass before, and in this one.
    hovered: Option<egui::Id>,
    hovers: Option<egui::Id>,
}

impl WheelOwner {
    /// The first list drawn in a pass works out whose the wheel is. The glide after a trackpad swipe stays with what
    /// the swipe scrolled, though the fingers were lifted in between.
    fn next_pass(&mut self, pass: u64, source: Option<egui::MouseWheelSource>) {
        if self.pass == pass {
            return;
        }
        // No list was drawn in the pass before.
        if self.pass + 1 != pass {
            *self = Self::default();
        }
        self.hovered = self.hovers.take();
        let glide = Some(egui::MouseWheelSource::Momentum);
        if source.is_some() && source != glide && (self.source.is_none() || self.source == glide) {
            self.owner = self.hovered;
        }
        self.pass = pass;
        self.source = source;
    }
}

/// Whether the wheel is the list's, with the pointer over it: when nothing scrolls yet, the next movement will be.
fn takes_wheel(ui: &Ui, list: egui::Id) -> bool {
    let id = egui::Id::unique(("insert-list-wheel", ui.ctx().viewport_id()));
    let pass = ui.ctx().cumulative_pass_nr();
    let source = ui.input(egui::InputState::scroll_source);
    ui.data_mut(|d| {
        let wheel: &mut WheelOwner = d.get_temp_mut_or_default(id);
        wheel.next_pass(pass, source);
        wheel.hovers = Some(list);
        source.is_none() || wheel.owner == Some(list)
    })
}

/// How far a trackpad moves, in points, for one step.
const STEP_POINTS: f32 = 17.0;

/// What [`insert_list`] drew.
pub(crate) struct Drawn {
    /// The first slot in view.
    pub first: usize,
    /// Whether the wheel is the list's: its chain is longer than the view, the scrolling began over it, and no key is
    /// held.
    pub scrolls: bool,
}

/// Draw the inserts of `track` as a scrolling list at `place`.
pub(crate) fn insert_list(app: &mut SoundApp, ui: &mut Ui, track: &Track, place: &ListPlace<'_>) -> Drawn {
    let mut ui = ui.new_child(egui::UiBuilder::new().id_salt("insert-list").max_rect(place.area));
    ui.shrink_clip_rect(place.area);
    let state_id = ui.scope_id().with(("insert-list-state", track.id.0, app.doc_epoch));
    let mut st: ListState = ui.data(|d| d.get_temp(state_id)).unwrap_or_default();
    let used = track.mixer.inserts.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
    let slots = place.slots(used);
    let end = place.last_first(slots);
    if let Some(&(slot, asked)) = app.extra.insert_reveals.slots.get(&track.id).filter(|(_, asked)| *asked > st.revealed) {
        st.revealed = asked;
        st.first = place.first_showing(st.first, slot);
    }
    let wheel = end > 0 && ui.rect_contains_pointer(place.area) && takes_wheel(&ui, state_id);
    if wheel {
        let step = place.step();
        st.carry -= wheel_steps(&ui);
        let whole = st.carry.trunc();
        st.carry -= whole;
        let to = (st.first / step) as f32 + whole;
        st.first = to.clamp(0.0, (end / step) as f32) as usize * step;
    } else {
        st.carry = 0.0;
    }
    // Columns start at a multiple of their length, also after the track's height changed it.
    st.first = (st.first / place.step() * place.step()).min(end);
    // What this pass shows; the focus can move `st.first` for the next one.
    let first = st.first;
    let mut focus = None;
    let clip = ui.clip_rect();
    let per = place.per as isize;
    let cell = |at: isize| {
        let (col, row) = if place.cols == 1 { (0, at) } else { (at.div_euclid(per), at.rem_euclid(per)) };
        (place.cell)(col, row)
    };
    for slot in 0..slots {
        let at = slot as isize - first as isize;
        // A slot out of view reaches the list's edge with the frame of its dot: no part of it may take a click there.
        let in_view = (0..per * place.cols as isize).contains(&at);
        ui.set_clip_rect(if in_view { clip } else { Rect::NOTHING });
        insert_slot(app, &mut ui, track, slot, cell(at));
        let ids = [("ins", track.id.0, slot), ("ins-dot", track.id.0, slot)].map(|id| ui.scope_id().with(id));
        if let Some(id) = ui.memory(|m| m.focused()).filter(|id| ids.contains(id)) {
            focus = Some((id, slot));
        }
    }
    if let Some((id, slot)) = focus.filter(|(id, _)| st.focused != Some(*id)) {
        let to = place.first_showing(st.first, slot).min(end);
        if to != st.first {
            st.first = to;
            ui.request_repaint();
        }
        app.extra.insert_reveals.focused = Some((id, cell(slot as isize - to as isize)));
        st.focused = Some(id);
    } else if focus.is_none() {
        st.focused = None;
    }
    ui.set_clip_rect(clip);
    if end > 0 {
        let (from, shown) = (first as f32 / slots as f32, (place.per * place.cols) as f32 / slots as f32);
        let thumb = Rect::from_min_size(place.bar.min + vec2(0.0, place.bar.height() * from), vec2(place.bar.width(), place.bar.height() * shown));
        let t = Tokens::current();
        ui.painter().rect_filled(thumb.intersect(place.bar), 1.0, t.scroll_thumb(t.strip_section, false));
    }
    let drawn = Drawn { first, scrolls: wheel && ui.input(|i| i.modifiers.is_none()) };
    ui.data_mut(|d| d.insert_temp(state_id, st));
    drawn
}

/// How many steps the wheel or trackpad moved up this frame. Sideways movement, and movement with a key held (zoom, or
/// Shift to scroll sideways), is the window's.
fn wheel_steps(ui: &Ui) -> f32 {
    ui.input(|i| {
        i.events
            .iter()
            .map(|e| match e {
                egui::Event::MouseWheel { unit, delta, modifiers, .. } if modifiers.is_none() && delta.y.abs() > delta.x.abs() => {
                    if *unit == egui::MouseWheelUnit::Point { delta.y / STEP_POINTS } else { delta.y }
                }
                _ => 0.0,
            })
            .sum()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(cols: usize, per: usize) -> ListPlace<'static> {
        ListPlace { area: Rect::NOTHING, cols, per, cell: &|_, _| Rect::NOTHING, bar: Rect::NOTHING }
    }

    /// The list scrolls only once the chain no longer leaves an empty slot in view, and then ends one empty slot past it.
    #[test]
    fn the_end_of_the_list_keeps_one_empty_slot_in_view() {
        for (cols, per) in [(1, 3), (1, 5), (2, 3), (2, 4)] {
            let place = place(cols, per);
            for used in 0..=INSERT_SLOTS {
                let slots = place.slots(used);
                let end = place.last_first(slots);
                let what = format!("{cols}x{per}, {used} used");
                assert_eq!(end > 0, (used + 1).min(INSERT_SLOTS) > cols * per, "{what}: scrolls only when it must");
                let in_view = end..(end + cols * per).min(INSERT_SLOTS);
                assert!(used == INSERT_SLOTS || in_view.contains(&used), "{what}: the empty slot after the chain is in view at the end");
                assert!(used == 0 || in_view.contains(&(used - 1)) || per == 1, "{what}: with the last plugin");
                for slot in 0..slots {
                    let first = place.first_showing(0, slot);
                    assert!((first..first + cols * per).contains(&slot) && first.is_multiple_of(place.step()), "{what}: slot {slot} from {first}");
                }
            }
        }
    }
}
