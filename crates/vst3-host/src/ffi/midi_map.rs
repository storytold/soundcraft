use super::{Arc, ComPtr, IComponentTrait, IEditControllerTrait, IMidiMappingTrait, MAX_PARAMS, PITCH_BEND, ok, read_c16, sv};
use soundcraft_dsp::ProgramList;
use std::collections::HashMap;
use vst3::Steinberg::Vst::{INoteExpressionControllerTrait, INoteExpressionPhysicalUIMappingTrait, IUnitInfoTrait};

/// MIDI channels.
pub(crate) const CHANNELS: usize = 16;
/// Controllers of one channel, by VST3's numbers: CCs 0–127, then [`AFTERTOUCH`] and [`PITCH_BEND`].
pub(crate) const CONTROLLERS: usize = PITCH_BEND + 1;
/// Most programs read from one list.
const MAX_PROGRAMS: i32 = 16_384;
/// Most units and program lists read from one plugin.
const MAX_UNITS: i32 = 4096;
/// Most kinds of note expression read from one plugin.
const MAX_EXPRESSIONS: i32 = 256;

/// What a plugin does with MIDI: read on the main thread, used while it processes.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MidiMap {
    /// Channels its event input keeps apart (0 without one).
    pub channels: u8,
    /// The parameter each controller drives (`IMidiMapping`), [`CONTROLLERS`] for each channel.
    controls: Vec<Option<u32>>,
    /// The parameter a program change sets on each channel, and its last step.
    programs: Vec<Option<(u32, i32)>>,
    /// What bend, CC 74 and pressure become for a single note. `None`: the plugin can't shape single notes.
    pub expression: Option<Expression>,
}

/// The note expression types a finger's movements drive.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Expression {
    /// Sideways: a bend.
    pub x: Option<u32>,
    /// Up and down: CC 74.
    pub y: Option<u32>,
    /// `None`: pressure goes to the plugin as poly pressure.
    pub z: Option<u32>,
}

impl MidiMap {
    pub fn control(&self, channel: u8, control: usize) -> Option<u32> {
        self.controls.get(usize::from(channel) * CONTROLLERS + control).copied().flatten()
    }

    /// The parameter and value of program `number` on `channel`.
    pub fn program(&self, channel: u8, number: u8) -> Option<(u32, f64)> {
        let (id, last) = self.programs.get(usize::from(channel)).copied().flatten()?;
        (last > 0 && i32::from(number) <= last).then(|| (id, f64::from(number) / f64::from(last)))
    }

    /// Main thread only.
    pub(super) fn read(component: &ComPtr<sv::IComponent>, controller: Option<&ComPtr<sv::IEditController>>) -> MidiMap {
        let (event, input) = (sv::MediaTypes_::kEvent as sv::MediaType, sv::BusDirections_::kInput as sv::BusDirection);
        // SAFETY: plain data; all-zero is valid.
        let mut bus: sv::BusInfo = unsafe { std::mem::zeroed() };
        // SAFETY: valid component; the index is checked against the count; `bus` is writable.
        let there = unsafe { component.getBusCount(event, input) > 0 && ok(component.getBusInfo(event, input, 0, &mut bus)) };
        let channels = if there { bus.channelCount.clamp(1, CHANNELS as i32) as u8 } else { 0 };
        let mut map = MidiMap { channels, ..MidiMap::default() };
        let Some(c) = controller else { return map };
        // Controllers may be mapped for effects without an event input too.
        let of_channels = i16::from(channels.max(1));
        if let Some(m) = c.cast::<sv::IMidiMapping>() {
            for channel in 0..of_channels {
                map.controls.extend((0..CONTROLLERS).map(|n| {
                    let mut id: sv::ParamID = 0;
                    let n = i16::try_from(n).unwrap_or(0);
                    // SAFETY: valid mapping interface on the main thread; `id` is a local.
                    ok(unsafe { m.getMidiControllerAssignment(0, channel, n, &mut id) }).then_some(id)
                }));
            }
        }
        let changers = program_changers(c);
        if there && !changers.is_empty() {
            let units = c.cast::<sv::IUnitInfo>();
            for channel in 0..i32::from(channels) {
                let mut unit: sv::UnitID = 0;
                // SAFETY: valid interface on the main thread; `unit` is a local.
                let known = units.as_ref().is_some_and(|u| ok(unsafe { u.getUnitByBus(event, input, 0, channel, &mut unit) }));
                let of_unit = changers.iter().find(|p| p.unit == unit).filter(|_| known || channel == 0);
                // The only one there is serves the first channel, whatever its unit.
                let only = changers.first().filter(|_| channel == 0 && changers.len() == 1);
                map.programs.push(of_unit.or(only).map(|p| (p.id, p.last)));
            }
        }
        map.expression = if there { expression(c) } else { None };
        map
    }
}

/// A parameter that selects a program (`kIsProgramChange`).
struct Changer {
    id: u32,
    unit: sv::UnitID,
    last: i32,
    title: String,
}

fn program_changers(c: &ComPtr<sv::IEditController>) -> Vec<Changer> {
    // SAFETY: valid controller.
    let n = unsafe { c.getParameterCount() }.clamp(0, MAX_PARAMS);
    (0..n)
        .filter_map(|i| {
            // SAFETY: `ParameterInfo` is plain data; all-zero is valid.
            let mut p: sv::ParameterInfo = unsafe { std::mem::zeroed() };
            // SAFETY: index below the count; `p` is writable.
            let read = ok(unsafe { c.getParameterInfo(i, &mut p) });
            let flags = p.flags & (super::instance::PARAM_PROGRAM | super::instance::PARAM_READ_ONLY);
            (read && flags == super::instance::PARAM_PROGRAM && p.stepCount > 0).then(|| Changer {
                id: p.id,
                unit: p.unitId,
                last: p.stepCount.min(MAX_PROGRAMS - 1),
                title: read_c16(&p.title),
            })
        })
        .collect()
}

/// What the plugin says a finger's movements drive (`INoteExpressionPhysicalUIMapping`), else the usual types it has.
fn expression(c: &ComPtr<sv::IEditController>) -> Option<Expression> {
    let types = c.cast::<sv::INoteExpressionController>()?;
    // SAFETY: valid interface on the main thread.
    let n = unsafe { types.getNoteExpressionCount(0, 0) }.clamp(0, MAX_EXPRESSIONS);
    let known: Vec<u32> = (0..n)
        .filter_map(|i| {
            // SAFETY: plain data; all-zero is valid.
            let mut info: sv::NoteExpressionTypeInfo = unsafe { std::mem::zeroed() };
            // SAFETY: valid interface; index below the count; `info` is writable.
            ok(unsafe { types.getNoteExpressionInfo(0, 0, i, &mut info) }).then_some(info.typeId)
        })
        .collect();
    if known.is_empty() {
        return None;
    }
    let has = |id: sv::NoteExpressionTypeIDs| Some(id as u32).filter(|id| known.contains(id));
    let usual = Expression { x: has(sv::NoteExpressionTypeIDs_::kTuningTypeID), y: has(sv::NoteExpressionTypeIDs_::kBrightnessTypeID), z: None };
    let Some(physical) = c.cast::<sv::INoteExpressionPhysicalUIMapping>() else { return Some(usual) };
    let none = sv::NoteExpressionTypeIDs_::kInvalidTypeID as u32;
    let mut map = [sv::PhysicalUITypeIDs_::kPUIXMovement, sv::PhysicalUITypeIDs_::kPUIYMovement, sv::PhysicalUITypeIDs_::kPUIPressure]
        .map(|id| sv::PhysicalUIMap { physicalUITypeID: id as u32, noteExpressionTypeID: none });
    let mut list = sv::PhysicalUIMapList { count: 3, map: map.as_mut_ptr() };
    // SAFETY: valid interface; the list points at the three writable entries on this frame.
    if !ok(unsafe { physical.getPhysicalUIMapping(0, 0, &mut list) }) {
        return Some(usual);
    }
    let [x, y, z] = map.map(|m| Some(m.noteExpressionTypeID).filter(|id| *id != none));
    Some(Expression { x, y, z })
}

/// The programs of the plugin's parts, by the parameter that selects them. Main thread only.
pub(super) fn program_lists(c: &ComPtr<sv::IEditController>) -> Arc<[ProgramList]> {
    let changers = program_changers(c);
    if changers.is_empty() {
        return Arc::default();
    }
    let info = c.cast::<sv::IUnitInfo>();
    // The list of each unit and the unit's name, and each list's name.
    let (mut units, mut lists) = (HashMap::new(), HashMap::new());
    if let Some(u) = &info {
        // SAFETY: valid interface on the main thread.
        let (nu, nl) = unsafe { (u.getUnitCount(), u.getProgramListCount()) };
        for i in 0..nu.clamp(0, MAX_UNITS) {
            // SAFETY: plain data; all-zero is valid.
            let mut x: sv::UnitInfo = unsafe { std::mem::zeroed() };
            // SAFETY: valid interface; index below the count; `x` is writable.
            if ok(unsafe { u.getUnitInfo(i, &mut x) }) {
                units.insert(x.id, (x.programListId, read_c16(&x.name)));
            }
        }
        for i in 0..nl.clamp(0, MAX_UNITS) {
            // SAFETY: plain data; all-zero is valid.
            let mut x: sv::ProgramListInfo = unsafe { std::mem::zeroed() };
            // SAFETY: valid interface; index below the count; `x` is writable.
            if ok(unsafe { u.getProgramListInfo(i, &mut x) }) {
                lists.insert(x.id, read_c16(&x.name));
            }
        }
    }
    changers
        .iter()
        .map(|p| {
            let unit = units.get(&p.unit);
            let list = unit.map(|(l, _)| *l).filter(|l| lists.contains_key(l));
            let program = |i: i32| {
                let mut s: sv::String128 = [0; 128];
                // SAFETY: valid interfaces on the main thread; `s` is a writable String128.
                let named =
                    list.zip(info.as_ref()).is_some_and(|(l, u)| ok(unsafe { u.getProgramName(l, i, &mut s) })) && !read_c16(&s).trim().is_empty();
                if !named {
                    s = [0; 128];
                    // SAFETY: as above.
                    unsafe { c.getParamStringByValue(p.id, f64::from(i) / f64::from(p.last), &mut s) };
                }
                let name = read_c16(&s).trim().to_string();
                if name.is_empty() { format!("{}", i + 1) } else { name }
            };
            // Parts that share one list are told apart by their own names.
            let shared = changers.iter().filter(|o| units.get(&o.unit).map(|(l, _)| *l) == list && list.is_some()).count() > 1;
            let of_list = list.and_then(|l| lists.get(&l)).filter(|_| !shared).cloned();
            let of_unit = unit.map(|(_, n)| n.clone());
            let name = [of_list, of_unit, Some(p.title.clone())].into_iter().flatten().find(|n| !n.trim().is_empty()).unwrap_or_default();
            ProgramList { name, param: p.id.to_string(), programs: (0..=p.last).map(program).collect() }
        })
        .collect()
}
