//! AFL/PFL solo listening. In the AFL or PFL solo mode a solo no longer mutes the other tracks in
//! the main mix: each soloed track is heard on the session's AFL/PFL path instead, after its fader
//! (AFL) or before it (PFL), through a listen bus in that path's format.
//!
//! - **Mode.** The stored solo mode is `afl` or `pfl` (with `+xor` for X-OR), and the session names
//!   an existing output path as its AFL/PFL path ([`AFL_PFL_PATH_KEY`]). Without such a path the
//!   mixer plays Solo In Place, whatever mode is stored ([`listen_mode`]).
//! - **Taps.** AFL taps the strip after its fader, VCA and mute, panned into the path's format by
//!   the track's own pan: a muted track is silent. PFL taps the strip after its inserts and before
//!   its fader and mute, with a neutral pan (a mono track in the middle, a stereo track left and
//!   right, no surround panner), so the fader and pan are not heard. A track the interface monitors
//!   directly has no software signal and adds nothing.
//! - **Delay compensation.** The bus lines up as an output path that shares the main mix's
//!   channels: track taps wait for the slowest aux return, as tracks routed to the main mix do;
//!   aux returns go in at once, and so do monitored inputs (and the input frames of a block a punch
//!   edge splits), but for the wait that lines them up with their own copy on the main mix (one that
//!   reaches it only through a subgroup or another aux comes as late as that copy, never later than
//!   the other tracks); the whole bus then waits for the master faders' inserts. Under the path plan
//!   ([`super::path_pdc`]) each strip waits for the main mix on its own lines instead.
//! - **Level.** AFL and PFL each have a level ([`AFL_LEVEL_KEY`], [`PFL_LEVEL_KEY`], 0 dB when
//!   absent), reached through a short glide. On a switch between them the audio already on its way
//!   through the bus's delay lines keeps its own mode's level. A solo switched on or off fades its
//!   track in or out over [`FADE`] samples.
//! - **Output.** The bus is added to its path's device channels; a path not wholly on outputs a
//!   device plays ([`super::MixEngine::set_unplayable_outputs`]) plays nothing, and the main mix plays
//!   on. When those channels overlap the
//!   ones the main mix plays on, the main mix (and anything else on the path's channels) is muted
//!   while a track is listened, crossfading over [`FADE`] samples. When the path is the main path
//!   itself, the bus takes the main mix's place before playback places and folds it, so the main
//!   path's placement and its fold to a narrower device apply unchanged.
//! - **Offline.** A bounce has no device channels: the bus is never in it, and with SIP muting off
//!   the bounce is the full mix.
//!
//! The bus's buffers are made when the device's channels are set ([`super::MixEngine::set_hardware_channels`]),
//! and its lookup tables with the strips (in realtime use from the parts made ahead), all off the audio
//! thread, so the first solo heard takes no memory. Its delay lines grow as the strips' do.

use super::{
    ChannelFormat, MAX_CHANNELS, PanLaw, PanSpec, Samples, Session, Strip, Track, TrackId, TrackKind, apply_matrix_span, build_matrix, db_to_gain,
    main_channels, main_first_channel, pan_pair, pan_segment, strip::Block, strip::DelayLine, strip_format,
};
use std::ops::{Bound, Range};

/// The `edit.flags` text key of the AFL/PFL path's name (`io.afl_pfl_path=<name>`).
pub const AFL_PFL_PATH_KEY: &str = "io.afl_pfl_path";
/// The `edit.values` key of the AFL listen level in dB.
pub const AFL_LEVEL_KEY: &str = "solo.afl_level_db";
/// The `edit.values` key of the PFL listen level in dB.
pub const PFL_LEVEL_KEY: &str = "solo.pfl_level_db";
/// The range of a listen level, dB. The bottom is silence.
pub const LISTEN_LEVEL_RANGE_DB: (f32, f32) = (-144.0, 6.0);

/// Samples over which a solo switched on or off fades its track, and the main mix crossfades with
/// the bus on a path that shares its channels.
pub const FADE: usize = 256;

/// Seconds a level change glides over.
const GLIDE_SECS: f32 = 0.005;

/// The `flags` entry that holds the AFL/PFL path's name: the key and `=`.
const PATH_PREFIX: &str = "io.afl_pfl_path=";

/// What a listened track is tapped as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListenMode {
    /// After the fader, pan and mute.
    Afl,
    /// Before the fader and mute, pan ignored.
    Pfl,
}

impl ListenMode {
    /// The id the solo mode is stored as: `afl` or `pfl`.
    pub fn id(self) -> &'static str {
        match self {
            ListenMode::Afl => "afl",
            ListenMode::Pfl => "pfl",
        }
    }

    /// The `edit.values` key of this mode's level.
    pub fn level_key(self) -> &'static str {
        match self {
            ListenMode::Afl => AFL_LEVEL_KEY,
            ListenMode::Pfl => PFL_LEVEL_KEY,
        }
    }

    /// The mode a stored id names: `afl` or `pfl`.
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "afl" => Some(ListenMode::Afl),
            "pfl" => Some(ListenMode::Pfl),
            _ => None,
        }
    }
}

/// The listen mode the session stores (`afl` or `pfl`, with or without `+xor`), whether or not it
/// has an AFL/PFL path.
pub fn stored_listen_mode(s: &Session) -> Option<ListenMode> {
    s.edit.solo_mode.split('+').next().and_then(ListenMode::from_id)
}

/// The name the session stores for its AFL/PFL path, as stored. Does not allocate.
pub fn afl_pfl_path(s: &Session) -> Option<&str> {
    let first = s.edit.flags.range::<str, _>((Bound::Included(PATH_PREFIX), Bound::Unbounded)).next()?;
    first.strip_prefix(PATH_PREFIX).filter(|name| !name.is_empty())
}

/// The index in `Session::outputs` of the AFL/PFL path: the output path its stored name names, in
/// any case. `None` with no path, or a name no output path has.
pub fn afl_pfl_path_index(s: &Session) -> Option<usize> {
    let name = afl_pfl_path(s)?;
    s.outputs.iter().position(|path| path.name.eq_ignore_ascii_case(name))
}

/// The listen mode in effect: the stored one when the AFL/PFL path names an output path. `None`:
/// Solo In Place.
pub fn listen_mode(s: &Session) -> Option<ListenMode> {
    stored_listen_mode(s).filter(|_| afl_pfl_path_index(s).is_some())
}

/// The level of `mode` in dB, within [`LISTEN_LEVEL_RANGE_DB`] (0 dB when not stored).
pub fn listen_level_db(s: &Session, mode: ListenMode) -> f32 {
    let (low, high) = LISTEN_LEVEL_RANGE_DB;
    let db = s.edit.value(mode.level_key(), 0.0) as f32;
    if db.is_finite() { db.clamp(low, high) } else { 0.0 }
}

/// Whether the solo silences `t` in the main mix, for displays such as the implied-mute shade of a
/// track's Mute key: never while the solos are listened on the AFL/PFL path.
pub fn solo_shades(s: &Session, t: &Track) -> bool {
    listen_mode(s).is_none() && super::solo_mutes(s, t)
}

/// Whether a soloed folder that sums tracks on a bus (a routing folder) is heard by its own output
/// (true), which holds those tracks, or by the tracks routed into it (false), its own inserts and
/// fader left out. Either way each is heard once: a track whose audio goes into a heard folder is
/// not heard again on its own.
pub(crate) const FOLDER_SOLO_HEARS_ITS_OUTPUT: bool = true;

/// How many folders deep a track's folders and its routing are followed.
const FOLDER_DEPTH: usize = 16;

/// Whether `t` has audio of its own to hear: not a MIDI or Video track, nor a folder that only holds
/// tracks (a basic folder, or one with no input).
fn audible(t: &Track) -> bool {
    !matches!(t.kind, TrackKind::Midi | TrackKind::Video | TrackKind::BasicFolder)
        && !(t.kind == TrackKind::Folder && t.mixer.input == super::Route::None)
}

/// Whether `t` is a folder that sums tracks on a bus: a routing folder.
fn sums(t: &Track) -> bool {
    t.kind == TrackKind::Folder && matches!(t.mixer.input, super::Route::Bus(_))
}

/// Where output path `i` puts the bus on a device of `channels` outputs: whether it is the main path,
/// the device channels it plays on (none when it doesn't fit), and its format (the main path's is the
/// main mix's). Another of any of them is another place for the bus. The main mix moving on or off
/// its channels is not: the main mix's mute crosses over then, and the bus plays on.
fn path_key(s: &Session, i: usize, channels: usize, main_device: usize, unplayable: &super::OutputMask) -> Option<PathKey> {
    let p = s.outputs.get(i)?;
    let lanes = if i == 0 { Some(main_device_channels(s, main_device)) } else { playable_lanes(p, channels, unplayable) };
    Some((i == 0, lanes, if i == 0 { s.main_format() } else { p.format }))
}

/// The device channels a named path (not the main path) plays on: none when it doesn't fit the
/// device's `channels`, or when a device can't play one of them now.
fn playable_lanes(p: &soundcraft_model::OutputPath, channels: usize, unplayable: &super::OutputMask) -> Option<Range<usize>> {
    super::fitted_channels(p, channels.min(super::MAX_HARDWARE_CHANNELS)).filter(|l| super::all_playable(unplayable, l.clone()))
}

/// See [`path_key`].
type PathKey = (bool, Option<Range<usize>>, ChannelFormat);

/// Whether `t` plays into nothing: no output (or one to a bus or path the session doesn't have) and
/// no send. A track that feeds nothing adds nothing to the mix, so AFL and PFL don't hear it.
fn feeds_nothing(s: &Session, t: &Track) -> bool {
    let nowhere = match &t.mixer.output {
        super::Route::None => true,
        super::Route::Bus(b) => s.bus(*b).is_none(),
        super::Route::Hardware(name) => !s.outputs.iter().any(|p| p.name.eq_ignore_ascii_case(name)),
        _ => false,
    };
    nowhere && t.mixer.sends.iter().all(Option::is_none)
}

/// How [`heard_with`] finds tracks: by id, and what plays each bus (routing folders, auxes and audio
/// tracks that monitor a bus, by index in the session's tracks, sorted by bus).
struct Find<'a, T> {
    track: T,
    readers: &'a [(super::BusId, usize)],
}

/// The active tracks that play a bus: routing folders, auxes, and audio tracks that hear a bus
/// ([`super::strip::listens`]; `armed`: record-armed ones too, as while recording or only monitoring
/// with Monitor Input on Record-Enabled Tracks on), as [`Find::readers`] keeps them.
fn bus_readers(s: &Session, armed: bool) -> impl Iterator<Item = (super::BusId, usize)> + '_ {
    let plays = move |t: &Track| super::routing::reads_bus(t) || (super::routing::can_play_bus(t) && super::strip::listens(s, t, armed));
    s.tracks.iter().enumerate().filter(move |(_, t)| plays(t) && !t.inactive).filter_map(|(i, t)| match t.mixer.input {
        super::Route::Bus(b) => Some((b, i)),
        _ => None,
    })
}

/// Room for walking the busses ([`goes_into`]): a mark for each track, one for each bus looked
/// through (at its first reader) and a stack of the readers still to follow. Made with the lookup
/// tables, so a walk takes no memory.
#[derive(Default)]
pub(crate) struct Walk {
    pub(crate) seen: Vec<bool>,
    pub(crate) expanded: Vec<bool>,
    pub(crate) stack: Vec<usize>,
    /// How many readers the walks of a block looked at, for a test of their cost.
    #[cfg(test)]
    pub(crate) looked: usize,
}

impl Walk {
    /// Whether a walk of `tracks` tracks finds its room.
    fn fits(&self, tracks: usize) -> bool {
        self.seen.capacity() >= tracks && self.expanded.capacity() >= tracks && self.stack.capacity() >= tracks
    }

    /// Room for a walk of `tracks` tracks. Allocates only when there is less.
    fn fit(&mut self, tracks: usize) {
        self.seen.reserve(tracks.saturating_sub(self.seen.len()));
        self.expanded.reserve(tracks.saturating_sub(self.expanded.len()));
        self.stack.reserve(tracks.saturating_sub(self.stack.len()));
    }
}

/// Whether `x`'s output reaches a track `hit` takes, through the busses it goes on and the tracks
/// that play them (routing folders, auxes, audio tracks monitoring a bus), one behind the other. Each
/// bus is looked through once and each reader followed once, so a walk costs at most the number of
/// readers, loops between busses included. Allocates nothing once `walk` has room for the session's
/// tracks.
fn goes_into<'a>(s: &'a Session, x: &'a Track, readers: &[(super::BusId, usize)], walk: &mut Walk, hit: &mut impl FnMut(&'a Track) -> bool) -> bool {
    walk.seen.clear();
    walk.seen.resize(s.tracks.len(), false);
    walk.expanded.clear();
    walk.expanded.resize(readers.len(), false);
    walk.stack.clear();
    let mut out = bus_of(&x.mixer.output);
    loop {
        if let Some(b) = out {
            let from = readers.partition_point(|e| e.0 < b);
            // A bus another reader led to already: its readers are on the stack or done.
            let first = readers.get(from).is_some_and(|e| e.0 == b);
            if first && walk.expanded.get_mut(from).is_some_and(|done| !std::mem::replace(done, true)) {
                for &(_, i) in readers.get(from..).unwrap_or_default().iter().take_while(|e| e.0 == b) {
                    #[cfg(test)]
                    {
                        walk.looked += 1;
                    }
                    let Some(seen) = walk.seen.get_mut(i).filter(|seen| !**seen) else { continue };
                    *seen = true;
                    let Some(r) = s.tracks.get(i) else { continue };
                    if hit(r) {
                        return true;
                    }
                    walk.stack.push(i);
                }
            }
        }
        let Some(next) = walk.stack.pop() else { return false };
        out = s.tracks.get(next).and_then(|r| bus_of(&r.mixer.output));
    }
}

/// The bus a route goes to, if it is one.
fn bus_of(route: &super::Route) -> Option<super::BusId> {
    match route {
        super::Route::Bus(b) => Some(*b),
        _ => None,
    }
}

/// Whether `t` is heard on the listen bus in AFL or PFL, its folders and routing found with `find`
/// and solos read with `solo`. A track is heard when it, or a folder it is in, is soloed; a MIDI
/// or Video track and a folder that only holds tracks have no audio to hear. A track whose audio
/// goes into a heard routing folder is heard there, not again ([`FOLDER_SOLO_HEARS_ITS_OUTPUT`]).
fn heard_with<'a, T>(s: &'a Session, t: &'a Track, find: &Find<'a, T>, (walk, back): (&mut Walk, &mut Walk), solo: &impl Fn(&Track) -> bool) -> bool
where
    T: Fn(TrackId) -> Option<&'a Track>,
{
    if !audible(t) || feeds_nothing(s, t) {
        return false;
    }
    // Soloed, or in a soloed folder, going outwards.
    let in_solo = |x: &'a Track| {
        let mut up = Some(x);
        for _ in 0..=FOLDER_DEPTH {
            let Some(f) = up else { return false };
            if solo(f) {
                return true;
            }
            up = f.folder.and_then(&find.track);
        }
        false
    };
    // The routing folders `t`'s output goes into, directly or through an aux or a track monitoring a
    // bus (a subgroup) on the way.
    if FOLDER_SOLO_HEARS_ITS_OUTPUT {
        if !in_solo(t) {
            return false;
        }
        // A folder heard for what goes into it. Folders that feed each other hold the same audio:
        // the one made first is heard for them all. A folder never stands in for itself, nor one that
        // plays into nothing.
        let heard_folder = |f: &'a Track| sums(f) && audible(f) && !feeds_nothing(s, f) && in_solo(f);
        let folder = heard_folder(t);
        !goes_into(s, t, find.readers, walk, &mut |f| {
            f.id != t.id && heard_folder(f) && (!folder || f.id < t.id || !goes_into(s, f, find.readers, back, &mut |x| x.id == t.id))
        })
    } else {
        !sums(t) && (in_solo(t) || goes_into(s, t, find.readers, walk, &mut |f| sums(f) && in_solo(f)))
    }
}

/// [`heard_with`] for one track, looking the others up in the session (for commands; the mixer
/// looks them up in tables it makes once a block). As during playback: a record-armed track that
/// hears a bus only while recording doesn't play it here.
pub fn listened(s: &Session, t: &Track) -> bool {
    let mut readers: Vec<_> = bus_readers(s, false).collect();
    readers.sort_unstable();
    let find = Find { track: |id: TrackId| s.track(id), readers: &readers };
    let mut folders = super::routing::FolderSolo::default();
    folders.update(s);
    let (mut walk, mut back) = (Walk::default(), Walk::default());
    heard_with(s, t, &find, (&mut walk, &mut back), &|x: &Track| super::routing::own_solo_source(s, x, &folders))
}

/// The device channels the main mix plays on, of the main device's `channels` (outputs other devices add
/// come after them and are not the main mix's), as playback places it: from
/// [`main_first_channel`] for its width, or folded onto the first one or two channels of a device
/// narrower than the main mix.
pub(crate) fn main_device_channels(s: &Session, channels: usize) -> Range<usize> {
    let first = main_first_channel(s, channels);
    let width = main_channels(s);
    if first + width <= channels { first..first + width } else { 0..channels.min(2) }
}

/// The loudest sample of each channel of the bus in a block (an array this wide has no `Default`).
#[derive(Clone, Copy)]
struct Peaks([f32; MAX_CHANNELS]);

impl Default for Peaks {
    fn default() -> Self {
        Peaks([0.0; MAX_CHANNELS])
    }
}

/// A level that glides to each new one over [`GLIDE_SECS`].
#[derive(Clone, Copy, Default)]
struct Glide {
    level: f32,
    from: f32,
    to: f32,
    left: usize,
}

impl Glide {
    fn at(level: f32) -> Self {
        Glide { level, from: level, to: level, left: 0 }
    }

    /// The level of the next frame, heading for `to`, a glide taking `frames`.
    fn next(&mut self, to: f32, frames: usize) -> f32 {
        if to != self.to {
            (self.from, self.to, self.left) = (self.level, to, frames);
        }
        if self.left > 0 {
            self.left -= 1;
            self.level = if self.left == 0 { self.to } else { self.level + (self.to - self.from) / frames as f32 };
        }
        self.level
    }
}

/// How a mode is written into the lines that delay it for the level; 0 is what an empty line reads.
fn mode_code(mode: ListenMode) -> f32 {
    match mode {
        ListenMode::Afl => 1.0,
        ListenMode::Pfl => 2.0,
    }
}

/// The listen bus and its state. See the module docs.
#[derive(Default)]
pub(crate) struct Listen {
    /// Track taps, which wait for the aux returns, in the path's format.
    wait: Vec<Vec<f32>>,
    /// Taps heard at once: aux returns and monitored inputs.
    now: Vec<Vec<f32>>,
    /// The aux returns' wait of the track taps.
    wait_line: DelayLine,
    /// Under the path plan, the track taps without their waits (`planned`): what `wait_line` keeps as
    /// its history, so the strip delay lines taking over (the plan given up) find the taps there as
    /// the strip's own output delay finds its audio ([`Listen::finish`]). With its LFE send before the
    /// low-pass.
    shadow: Vec<Vec<f32>>,
    lfe_shadow: Vec<f32>,
    /// The path plan lines this block up.
    pub(crate) planned: bool,
    /// The session has an AFL/PFL path the device can hear, so a switch to PFL may come in any block:
    /// the strips keep their pre-fader history then, in Solo In Place too ([`Listen::wants_pre`]),
    /// and a solo right after the switch finds it lined up.
    may_listen: bool,
    /// The master inserts' wait of the track taps, and of the others.
    bus_line: DelayLine,
    now_line: DelayLine,
    /// The mode of each frame, waiting as long as the track taps do, and as long as the others: a
    /// switch between AFL and PFL changes the level where the taps it switched come out.
    mode_line: DelayLine,
    mode_now_line: DelayLine,
    mode_env: Vec<Vec<f32>>,
    mode_now_env: Vec<Vec<f32>>,
    /// How much the main mix is muted at each frame for the track taps, waiting as long as they
    /// do, and for the aux and monitored-input taps (which wait for the master inserts only).
    mute_line: DelayLine,
    mute_now_line: DelayLine,
    mute_env: Vec<Vec<f32>>,
    mute_now_env: Vec<Vec<f32>>,
    /// What the surround panners send to the LFE channel, before its low-pass: of the waiting taps
    /// and of the others, with the low-pass of each.
    lfe_wait: Vec<f32>,
    lfe_now: Vec<f32>,
    lfe_filters: Option<[super::lfe::LfeFeed; 3]>,
    /// The session's LFE low-pass corner for this block, Hz (0: off).
    lfe_hz: f32,
    /// This block's lookup tables: every track by id, the routing folders and auxes by the bus they read,
    /// and the tracks heard, all sorted. Each has room for every track of the session, made when the
    /// strips are ([`Listen::fit_tables`]), so the first solo heard takes no memory.
    pub(crate) by_id: Vec<(TrackId, usize)>,
    pub(crate) folders: Vec<(super::BusId, usize)>,
    pub(crate) heard: Vec<TrackId>,
    pub(crate) walk: Walk,
    /// The walk back from a folder `walk` reached, to see whether it feeds the track walked from.
    pub(crate) walk_back: Walk,
    /// After a reset the lines hold nothing: for that many frames the mute stays where it was.
    hold: Option<usize>,
    hold_value: f32,
    /// Where the bus played in the last block, and whether that shared the main mix's channels.
    lanes: Option<Range<usize>>,
    overlap: bool,
    /// Where the bus plays: the main path or not, its first channel and its format.
    path_key: Option<PathKey>,
    /// The mode left AFL/PFL, or the path went, this many frames ago: the mode and path go on
    /// for the taps to fade out and the main mix to come back through the delay lines.
    leaving: Option<usize>,
    /// The buffers are made.
    ready: bool,
    sample_rate: f32,
    /// This block's mode, and the path (index into `Session::outputs`) it is heard on.
    mode: Option<ListenMode>,
    path: Option<usize>,
    fmt: ChannelFormat,
    channels: usize,
    /// A track (not an aux or a monitored input) is listened in this block.
    any: bool,
    /// An aux or a monitored input is listened in this block.
    any_now: bool,
    /// A track listened with its input heard at once in the last block waits now (a punch-out): the
    /// main mix's mute is handed over to the long line.
    handover: bool,
    /// The engine was reset (a play or a locate) since the last block, and this block is the first after
    /// it: the solos and the main mix's mute take their targets at once.
    fresh: bool,
    fresh_block: bool,
    /// The bus's path shares the main mix's channels (or is its own path), as of [`Listen::begin`].
    shares_main: bool,
    /// The hardware outputs no device can play now ([`super::MixEngine::set_unplayable_outputs`]).
    pub(crate) unplayable: super::OutputMask,
    /// This block a record-armed track hears its input (recording, or only monitoring), as
    /// [`super::strip::listens`] takes it: one that hears a bus plays it.
    pub(crate) armed_hear: bool,
    /// The muting of the main mix for each kind of tap as the last block left it (0: heard, 1: muted).
    mute: f32,
    mute_now: f32,
    /// The level of the track taps and of the others, as the last block left them.
    level: Glide,
    level_now: Glide,
    /// The level has been taken since listening began: a change after it glides, the first is in place.
    level_set: bool,
    /// The loudest sample of each channel of the bus in the last block.
    peaks: Peaks,
}

impl Listen {
    /// Makes the buffers for blocks of `max_block` frames at `sample_rate`. Allocates: off the audio
    /// thread.
    pub(crate) fn prepare(&mut self, max_block: usize, sample_rate: f32) {
        self.set_sample_rate(sample_rate);
        if self.ready && self.wait.first().map_or(0, Vec::len) == max_block {
            return;
        }
        self.wait = vec![vec![0.0; max_block]; MAX_CHANNELS];
        self.now = vec![vec![0.0; max_block]; MAX_CHANNELS];
        self.shadow = vec![vec![0.0; max_block]; MAX_CHANNELS];
        self.lfe_shadow = vec![0.0; max_block];
        self.mute_env = vec![vec![0.0; max_block]; 1];
        self.mute_now_env = vec![vec![0.0; max_block]; 1];
        self.mode_env = vec![vec![0.0; max_block]; 1];
        self.mode_now_env = vec![vec![0.0; max_block]; 1];
        for line in [&mut self.wait_line, &mut self.bus_line, &mut self.now_line] {
            line.reserve(MAX_CHANNELS);
        }
        self.mode_line.reserve(1);
        self.mode_now_line.reserve(1);
        self.mute_line.reserve(1);
        self.mute_now_line.reserve(1);
        self.lfe_wait = vec![0.0; max_block];
        self.lfe_now = vec![0.0; max_block];
        let mut filters = [super::lfe::LfeFeed::new(), super::lfe::LfeFeed::new(), super::lfe::LfeFeed::new()];
        filters.iter_mut().for_each(|f| f.prepare(max_block));
        self.lfe_filters = Some(filters);
        self.ready = true;
    }

    /// Whether the lookup tables have room for `tracks` tracks.
    pub(crate) fn tables_fit(&self, tracks: usize) -> bool {
        self.by_id.capacity() >= tracks
            && self.folders.capacity() >= tracks
            && self.heard.capacity() >= tracks
            && self.walk.fits(tracks)
            && self.walk_back.fits(tracks)
    }

    /// Room in the lookup tables for `tracks` tracks. Allocates only when they have less: in realtime
    /// use the parts made ahead bring it ([`super::MixEngine::offer`]).
    pub(crate) fn fit_tables(&mut self, tracks: usize) {
        self.by_id.reserve(tracks.saturating_sub(self.by_id.len()));
        self.folders.reserve(tracks.saturating_sub(self.folders.len()));
        self.heard.reserve(tracks.saturating_sub(self.heard.len()));
        self.walk.fit(tracks);
        self.walk_back.fit(tracks);
    }

    /// The rate the level glide is timed by.
    pub(crate) fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
    }

    /// Forget what the delay lines hold (a stop, a seek, or monitoring that stops), and start the
    /// next block at the levels it asks for. No allocation.
    pub(crate) fn reset(&mut self) {
        if self.leaving.is_some() {
            // The lines are emptied: nothing is left to fade out.
            self.end_listening();
        }
        for line in [&mut self.wait_line, &mut self.bus_line, &mut self.now_line, &mut self.mode_line, &mut self.mode_now_line] {
            line.clear();
        }
        self.handover = false;
        self.mute_line.clear();
        self.mute_now_line.clear();
        if let Some(filters) = &mut self.lfe_filters {
            filters.iter_mut().for_each(super::lfe::LfeFeed::reset);
        }
        // The lines no longer say how muted the main mix is: it stays as it was until they do,
        // so a play or a locate while listening lets no burst of the main mix through.
        self.hold = None;
        self.hold_value = self.mute.max(self.mute_now);
        (self.level, self.level_now) = (Glide::at(self.level.to), Glide::at(self.level_now.to));
        self.peaks = Peaks::default();
        self.fresh = true;
    }

    /// Nothing is listened any more: the mode, the path and the main mix's mute start from nothing.
    fn end_listening(&mut self) {
        (self.leaving, self.mode, self.path, self.lanes, self.overlap, self.path_key) = (None, None, None, None, false, None);
        (self.mute, self.mute_now, self.hold_value) = (0.0, 0.0, 0.0);
        self.level_set = false;
    }

    /// Where its buffers are and how much room they have, for tests that see a render make none.
    #[cfg(test)]
    pub(crate) fn places(&self) -> Vec<(usize, usize)> {
        use super::strip::place;
        let planar = [&self.wait, &self.now, &self.shadow, &self.mute_env, &self.mute_now_env, &self.mode_env, &self.mode_now_env];
        let lines = [&self.wait_line, &self.bus_line, &self.now_line, &self.mute_line, &self.mute_now_line, &self.mode_line, &self.mode_now_line]
            .map(|l| &l.bufs);
        let mut out: Vec<_> = planar.into_iter().chain(lines).flat_map(|b| std::iter::once(place(b)).chain(b.iter().map(place))).collect();
        out.extend([
            place(&self.lfe_wait),
            place(&self.lfe_now),
            place(&self.lfe_shadow),
            place(&self.by_id),
            place(&self.folders),
            place(&self.heard),
            place(&self.walk.seen),
            place(&self.walk.expanded),
            place(&self.walk.stack),
            place(&self.walk_back.seen),
            place(&self.walk_back.expanded),
            place(&self.walk_back.stack),
        ]);
        out
    }

    /// The loudest sample of each channel of the bus in the last block.
    pub(crate) fn peaks(&self) -> [f32; MAX_CHANNELS] {
        self.peaks.0
    }

    /// Start a block of `frames` on a device of `device_channels` outputs: find the mode and the
    /// path, and empty the taps. Offline (no device channels) nothing is listened.
    pub(crate) fn begin(
        &mut self,
        s: &Session,
        folders: &super::routing::FolderSolo,
        frames: usize,
        (device_channels, main_device): (usize, usize),
        lfe_hz: f32,
    ) {
        self.lfe_hz = lfe_hz;
        // The peaks are this block's: those of the last one have been read.
        self.peaks = Peaks::default();
        for lfe in [&mut self.lfe_wait, &mut self.lfe_now, &mut self.lfe_shadow] {
            lfe.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
        let mode = if self.ready && device_channels > 0 { listen_mode(s) } else { None };
        self.may_listen = self.ready && device_channels > 0 && afl_pfl_path_index(s).is_some();
        let key = mode.and_then(|_| afl_pfl_path_index(s)).and_then(|i| path_key(s, i, device_channels, main_device, &self.unplayable));
        (self.any, self.any_now, self.handover) = (false, false, false);
        self.fresh_block = std::mem::take(&mut self.fresh);
        if self.fresh_block && self.mode.is_some() && (mode.is_none() || key != self.path_key) {
            // Changed while nothing played: the reset emptied the lines, so nothing is left to fade out,
            // and the new mode or path is in place at once.
            self.end_listening();
        }
        if self.mode.is_some() && (mode.is_none() || key != self.path_key) {
            // Back to Solo In Place, the path gone, or moved to other channels or another width:
            // the old mode and path go on while what is listened fades out and the main mix fades
            // back in ([`Listen::finish`] ends them). Then, on a new path, it fades in there.
            self.leaving.get_or_insert(0);
            // Only the channels the bus plays on are written.
            let n = self.channels;
            for c in self.wait.iter_mut().take(n).chain(self.now.iter_mut().take(n)).chain(self.shadow.iter_mut().take(n)) {
                c.iter_mut().take(frames).for_each(|x| *x = 0.0);
            }
            return;
        }
        // Listening again before the fade was over goes on from where it is.
        self.leaving = None;
        self.mode = mode;
        self.path = mode.and_then(|_| afl_pfl_path_index(s));
        self.path_key = key;
        let main = main_device_channels(s, main_device);
        self.shares_main =
            self.path_key.as_ref().is_some_and(|(own, lanes, _)| *own || lanes.as_ref().is_some_and(|l| l.start < main.end && main.start < l.end));
        if self.path.is_some() {
            self.find_heard(s, folders);
        }
        let Some(path) = self.path else { return };
        let fmt = if path == 0 { s.main_format() } else { s.outputs.get(path).map_or(ChannelFormat::Stereo, |p| p.format) };
        let channels = if path == 0 { main_channels(s) } else { fmt.channels().clamp(1, MAX_CHANNELS) };
        if (fmt, channels) != (self.fmt, self.channels) {
            // Another layout: what the lines and the LFE low-passes hold was in the old one.
            self.wait_line.clear();
            self.bus_line.clear();
            self.now_line.clear();
            if let Some(filters) = &mut self.lfe_filters {
                filters.iter_mut().for_each(super::lfe::LfeFeed::reset);
            }
        }
        // The channels the bus plays on now, and those of a wider layout before it, which may hold its last block.
        let n = channels.max(self.channels);
        (self.fmt, self.channels) = (fmt, channels);
        for c in self.wait.iter_mut().take(n).chain(self.now.iter_mut().take(n)).chain(self.shadow.iter_mut().take(n)) {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
    }

    /// Which tracks are heard in this block ([`heard_with`]), through tables made once for it, so a
    /// block costs about the session's size, however deep its folders. Allocates nothing once the
    /// session's strips are made.
    fn find_heard(&mut self, s: &Session, solo_folders: &super::routing::FolderSolo) {
        let (by_id, folders, heard) = (&mut self.by_id, &mut self.folders, &mut self.heard);
        let (walk, back) = (&mut self.walk, &mut self.walk_back);
        heard.clear();
        if !super::routing::any_solo(s) {
            return;
        }
        by_id.clear();
        by_id.extend(s.tracks.iter().enumerate().map(|(i, t)| (t.id, i)));
        by_id.sort_unstable();
        folders.clear();
        folders.extend(bus_readers(s, self.armed_hear));
        folders.sort_unstable();
        let (by_id, folders) = (&*by_id, &*folders);
        let find = Find {
            track: |id: TrackId| by_id.binary_search_by_key(&id, |e| e.0).ok().and_then(|k| by_id.get(k)).and_then(|e| s.tracks.get(e.1)),
            readers: folders,
        };
        let solo = |x: &Track| super::routing::own_solo_source(s, x, solo_folders);
        heard.extend(s.tracks.iter().filter(|t| heard_with(s, t, &find, (&mut *walk, &mut *back), &solo)).map(|t| t.id));
        heard.sort_unstable();
    }

    /// Whether strips keep their pre-fader signal, lined up, in this block: in AFL as in PFL, so a
    /// switch between them (and the fade out after one) finds it ready, whatever the blocks' lengths.
    pub(crate) fn wants_pre(&self) -> bool {
        self.mode().is_some() || self.may_listen
    }

    /// The mode of the block being rendered, if a track can be listened in it.
    pub(crate) fn mode(&self) -> Option<ListenMode> {
        self.mode.filter(|_| self.path.is_some())
    }

    /// Adds `t`'s strip to the bus when it is listened (or still fading out), after the strip's
    /// alignment. `law` is the session's pan law; `planned` how long the strip waits for the main mix
    /// under the path plan, and `kept` how long its input frames wait without it. `plays_bus`: the
    /// strip plays a bus in this block (an aux or folder, or an audio track that hears a bus), so it
    /// renders after the tracks that fill it and is lined up with the aux returns already.
    pub(crate) fn tap(&mut self, t: &Track, strip: &mut Strip, blk: Block, law: PanLaw, (planned, kept): (Option<usize>, usize), plays_bus: bool) {
        let Some(mode) = self.mode() else {
            strip.listen_gain = 0.0;
            strip.listen_old = None;
            // An aux's pre-fader line goes on as a track's pre-fader alignment does while a switch to
            // PFL may come ([`Listen::wants_pre`]); else what it holds is no longer the audio just
            // before the next solo. The other lines are primed from the strip's own when needed.
            let pre = strip.pre.len() == strip.buf.len() && strip.pre.first().is_some_and(|c| c.len() >= blk.frames);
            let room = strip.outbuf.len() == strip.buf.len() && strip.outbuf.first().is_some_and(|c| c.capacity() >= blk.frames);
            if self.may_listen && plays_bus && pre && room {
                super::fill_from(&mut strip.outbuf, &strip.pre, blk.frames);
                strip.listen_align.set(planned.unwrap_or(strip.align.len), strip.outbuf.len());
                strip.listen_align.process(&mut strip.outbuf, blk.frames);
            } else {
                strip.listen_align.clear();
            }
            strip.listen_as_aux = plays_bus;
            strip.listen_post.clear();
            strip.listen_pre.clear();
            strip.listen_kept.clear();
            strip.listen_kept_pre.clear();
            return;
        };
        // The interface monitors it: it has no software signal, so nothing goes on the bus, not even a fade
        // out (that would be its raw input, or an older block).
        if strip.direct_monitor {
            strip.forget_listen();
            strip.listen_kept.clear();
            strip.listen_kept_pre.clear();
            return;
        }
        let listened = self.leaving.is_none() && self.heard.binary_search(&t.id).is_ok();
        let target = if listened { 1.0 } else { 0.0 };
        let frames = blk.frames;
        // From AFL to PFL or back with the solo held: the tap it was heard by fades out while the
        // new one fades in, so the fader's level comes or goes without a step.
        if strip.listen_mode != Some(mode) {
            // Back to the tap still fading out: it goes on from where its fade is.
            let back = strip.listen_old.take().filter(|(was, _)| *was == mode).map_or(0.0, |(_, gain)| gain);
            strip.listen_old = strip.listen_mode.filter(|_| strip.listen_gain > 0.0).map(|was| (was, strip.listen_gain));
            (strip.listen_mode, strip.listen_gain) = (Some(mode), back);
        }
        if self.fresh_block {
            // After a play or a locate, a solo changed while nothing played is in place at once.
            (strip.listen_gain, strip.listen_old) = (target, None);
        }
        let start = strip.listen_gain;
        strip.listen_gain = ramp_end(start, target, frames);
        // Tapped as an aux: it waits for no aux return, and its pre-fader signal (which its alignment
        // left as it was) waits in its own line.
        let aux = plays_bus;
        if strip.listen_as_aux != aux {
            // Into a bus or out of one (a punch edge, monitoring on or off): what its pre-fader lines
            // hold is no longer the audio just before.
            strip.listen_align.clear();
            strip.listen_pre.clear();
        }
        strip.listen_as_aux = aux;
        // Without the path plan a track's input frames wait `kept` in its own lines, at their tap's fade,
        // on a path that shares the main mix's channels; on one apart from it they need not.
        let ch = strip.buf.len();
        let room = |b: &[Vec<f32>]| b.len() == ch && b.first().is_some_and(|c| c.capacity() >= frames);
        let fits = room(&strip.listen_buf) && room(&strip.outbuf);
        let kept = if aux || planned.is_some() || !self.shares_main || !fits { 0 } else { kept };
        let old = strip.listen_old.take();
        let heard_now = start > 0.0 || target > 0.0 || old.is_some();
        // Lines that still hold input (the path plan took over, or the input no longer waits) play it
        // out, while new input goes the usual way. Nothing to write and nothing held: nothing to do.
        let held = !strip.listen_kept.is_empty() || !strip.listen_kept_pre.is_empty();
        // (Without room for its buffers, which a strip in the blocks always has, nothing is fed.)
        let keeping = fits && ((kept > 0 && heard_now) || held);
        // The main mix's mute goes with the taps: those that wait for the aux returns, or not. An
        // input that waits mutes it as the waiting taps do. A track whose input was heard at once and
        // now waits (a punch-out) hands its mute over to the long line ([`Listen::finish`]).
        let was_at_once = std::mem::take(&mut strip.listen_at_once);
        if target > 0.0 {
            if aux {
                self.any_now = true;
            } else if strip.heard_whole_block() && kept > 0 {
                // On the long line already: nothing to hand over at a punch-out.
                self.any = true;
            } else if strip.heard_whole_block() {
                self.any_now = true;
                strip.listen_at_once = true;
            } else {
                self.any = true;
                self.handover |= was_at_once;
            }
        }
        let part = if kept > 0 { Part::Waiting } else { Part::All };
        if keeping {
            // Before the path plan's lines fill the same buffers. Each tap's fade, AFL's and PFL's,
            // goes into its line with the input.
            let fade = |m: ListenMode| match old {
                _ if m == mode => (start, target),
                Some((was, gain)) if was == m => (gain, 0.0),
                _ => (0.0, 0.0),
            };
            feed_kept(strip, frames, kept, fade(ListenMode::Afl), fade(ListenMode::Pfl));
            for m in [ListenMode::Afl, ListenMode::Pfl] {
                self.add_tap(t, strip, blk, law, m, (1.0, 1.0), Part::Kept(kept));
            }
        }
        // An aux's pre-fader signal waits in its own line, fed in every block of AFL and PFL, soloed
        // or not, as a track's pre-fader alignment is: a solo, or a switch to PFL, finds it lined up
        // however long the wait.
        // Under the path plan, how long the strip waits for the main mix on the bus (its own lines don't).
        let planned = planned.filter(|_| room(&strip.listen_buf) && room(&strip.outbuf));
        strip.listen_wait = planned;
        if aux && strip.pre.len() == strip.buf.len() && strip.pre.first().is_some_and(|c| c.len() >= frames) {
            super::fill_from(&mut strip.outbuf, &strip.pre, frames);
            strip.listen_align.set(planned.unwrap_or(strip.align.len), strip.outbuf.len());
            strip.listen_align.process(&mut strip.outbuf, frames);
        }
        feed_planned(strip, aux, planned, frames);
        if let Some((was, gain)) = old {
            self.add_tap(t, strip, blk, law, was, (gain, 0.0), part);
            let left = ramp_end(gain, 0.0, frames);
            strip.listen_old = (left > 0.0).then_some((was, left));
        }
        if start == 0.0 && target == 0.0 {
            return;
        }
        self.add_tap(t, strip, blk, law, mode, (start, target), part);
    }

    /// Adds `part` of `t`'s strip tapped as `mode` to the bus, its gain going from `start` towards
    /// `target` over the block.
    #[allow(clippy::too_many_arguments)]
    fn add_tap(&mut self, t: &Track, strip: &mut Strip, blk: Block, law: PanLaw, mode: ListenMode, (start, target): (f32, f32), part: Part) {
        let frames = blk.frames;
        let aux = strip.listen_as_aux;
        let planned = strip.listen_wait;
        let src: &[Vec<f32>] = match mode {
            // What its line plays of the input, faded already ([`feed_kept`]).
            ListenMode::Afl if matches!(part, Part::Kept(_)) => &strip.listen_buf,
            ListenMode::Pfl if matches!(part, Part::Kept(_)) => &strip.outbuf,
            ListenMode::Afl if planned.is_some() => &strip.listen_buf,
            ListenMode::Afl => &strip.buf,
            // Filled in every block of AFL and PFL; a block where it is not has nothing to fade.
            ListenMode::Pfl if strip.pre.len() != strip.buf.len() || strip.pre.first().is_none_or(|c| c.len() < frames) => return,
            // A track's pre-fader signal is lined up already. An aux's is not (its pre-fader sends
            // leave it as it is): it waited in its own line ([`Listen::tap`]) as long as the aux's output does.
            ListenMode::Pfl if aux || planned.is_some() => &strip.outbuf,
            ListenMode::Pfl => &strip.pre,
        };
        let ns = src.len().min(MAX_CHANNELS);
        let src_fmt = strip_format(t, ns);
        let (fmt, nd) = (self.fmt, self.channels);
        let whole = strip.heard_whole_block();
        // A block a punch edge splits: its input frames were heard without a wait.
        let heard = if whole { 0..0 } else { strip.heard.start.min(frames)..strip.heard.end.min(frames) };
        // A whole block of monitored input plays without the wait. An aux on a hardware input has no
        // such frames: what it plays waits in its listen line.
        let lined_up =
            blk.clock(planned.filter(|_| !whole || strip.heard.is_empty()).map_or(strip.send_post_age, |w| strip.send_post_age.delayed(w)));
        let heard_clock = blk.clock(strip.send_post_age.sooner(strip.align.len));
        let spans = match part {
            // The line's whole block, input that waited.
            Part::Kept(_) => [(0..frames, true), (0..0, false), (0..0, false)],
            // Its input is in the line: only the frames that aren't.
            Part::Waiting if whole => [(0..0, false), (0..0, false), (0..0, false)],
            Part::Waiting => [(0..heard.start, false), (0..0, true), (heard.end..frames, false)],
            Part::All => [(0..heard.start, false), (heard.clone(), true), (heard.end..frames, false)],
        };
        let heard_clock = match part {
            Part::Kept(kept) => blk.clock(strip.send_post_age.sooner(strip.align.len).delayed(kept)),
            _ => heard_clock,
        };
        // Under the path plan, the waiting taps undelayed, for `wait_line`'s history (`shadow`): the
        // strip's own signal, lined up by nothing under the plan, at its own time.
        let raw: Option<&[Vec<f32>]> = match mode {
            _ if planned.is_none() || aux || !matches!(part, Part::All | Part::Waiting) => None,
            ListenMode::Afl => Some(&strip.buf),
            ListenMode::Pfl => Some(&strip.pre),
        };
        let raw_clock = blk.clock(strip.send_post_age);
        let shape = Shape { t, mode, src_fmt, ns, fmt, nd, law, lfe_hz: self.lfe_hz, gains: (start, target) };
        for (span, live) in spans {
            if span.is_empty() {
                continue;
            }
            let waits = !(live || aux || whole);
            if let (true, Some(raw)) = (waits, raw) {
                shape.mix(raw, span.clone(), raw_clock, self.shadow.get_mut(..nd).unwrap_or(&mut []), &mut self.lfe_shadow);
            }
            let (dst, lfe) = if !waits { (&mut self.now, &mut self.lfe_now) } else { (&mut self.wait, &mut self.lfe_wait) };
            let Some(dst) = dst.get_mut(..nd) else { continue };
            let clock = if live { heard_clock } else { lined_up };
            shape.mix(src, span, clock, dst, lfe);
        }
    }
}

/// How one tap goes onto the bus ([`Listen::add_tap`]): the track and mode, the source's format and
/// width, the bus's, the pan law, the LFE low-pass corner and the fade.
struct Shape<'a> {
    t: &'a Track,
    mode: ListenMode,
    src_fmt: ChannelFormat,
    ns: usize,
    fmt: ChannelFormat,
    nd: usize,
    law: PanLaw,
    lfe_hz: f32,
    gains: (f32, f32),
}

impl Shape<'_> {
    /// Adds `span` of `src` (at `clock`, for the pan's automation) into `dst` and, the LFE send of a
    /// surround pan, `lfe`.
    fn mix(&self, src: &[Vec<f32>], span: Range<usize>, clock: super::send_automation::Clock, dst: &mut [Vec<f32>], lfe: &mut [f32]) {
        let Shape { t, mode, src_fmt, ns, fmt, nd, law, lfe_hz, gains: (start, target) } = *self;
        match mode {
            ListenMode::Pfl => {
                // PFL ignores the track's pan: a mono track sits in the middle, a stereo one
                // left and right. Its mono-to-stereo law stays -3 dB whatever pan law the
                // session has, while AFL follows the session's law like any route.
                let stereo = if ns == 1 { [0.0, 0.0] } else { [-1.0, 1.0] };
                let m = listen_matrix(src_fmt, ns, fmt, nd, &PanSpec { stereo, surround: None }, PanLaw::Minus3);
                add_faded(src, span, dst, &m, start, target);
            }
            ListenMode::Afl => {
                let mut at = span.start;
                while at < span.end {
                    let (pos, end): (Samples, usize) = pan_segment(t, clock, at, span.end);
                    let end = end.clamp(at + 1, span.end);
                    let spec = PanSpec { stereo: pan_pair(t, ns, pos), surround: t.mixer.surround.as_ref() };
                    // With the session's LFE low-pass on, the panner's LFE send is filtered
                    // apart, as on the main mix ([`Listen::finish`] filters it).
                    match (lfe_hz > 0.0).then(|| super::lfe::split(src_fmt, ns, fmt, nd, &spec, law)).flatten() {
                        Some(split) => {
                            add_faded(src, at..end, dst, &split.rest, start, target);
                            add_lfe(src, at..end, lfe, &split.gains, start, target);
                        }
                        None => add_faded(src, at..end, dst, &listen_matrix(src_fmt, ns, fmt, nd, &spec, law), start, target),
                    }
                    at = end;
                }
            }
        }
    }
}

impl Listen {
    /// The track taps (in `wait`) and the others (in `now`), each times the level of the mode they
    /// were tapped in, gliding there from the level they had; then both in `wait`, their peaks
    /// measured. `aux` and `master` are the waits of [`Listen::finish`]: a switch between AFL and PFL
    /// reaches each kind of tap as late as its audio does.
    fn apply_level(&mut self, s: &Session, mode: ListenMode, frames: usize, (aux, master): (usize, usize)) {
        let (afl, pfl) = (db_to_gain(listen_level_db(s, ListenMode::Afl)), db_to_gain(listen_level_db(s, ListenMode::Pfl)));
        // An empty line (0) reads as the mode in effect.
        let level_of = |code: f32| {
            let mode = if code == mode_code(ListenMode::Afl) {
                ListenMode::Afl
            } else if code == mode_code(ListenMode::Pfl) {
                ListenMode::Pfl
            } else {
                mode
            };
            if mode == ListenMode::Afl { afl } else { pfl }
        };
        let now_code = mode_code(mode);
        for (line, env, len) in [(&mut self.mode_line, &mut self.mode_env, aux + master), (&mut self.mode_now_line, &mut self.mode_now_env, master)] {
            env.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = now_code));
            line.set(len, 1);
            line.process(env, frames);
        }
        let (Some(codes), Some(codes_now)) = (self.mode_env.first(), self.mode_now_env.first()) else { return };
        if !self.level_set || self.fresh_block {
            // Listening begins at its level: the solos' fade in is the only ramp. So does the first
            // block after a play or a locate, whatever changed while stopped.
            (self.level, self.level_now, self.level_set) = (Glide::at(level_of(now_code)), Glide::at(level_of(now_code)), true);
        }
        let glide = ((self.sample_rate * GLIDE_SECS) as usize).max(1);
        let wait = self.wait.get_mut(..self.channels).unwrap_or(&mut []);
        for (i, (code, code_now)) in codes.iter().zip(codes_now).take(frames).enumerate() {
            let level = self.level.next(level_of(*code), glide);
            let level_now = self.level_now.next(level_of(*code_now), glide);
            for (w, n) in wait.iter_mut().zip(&self.now) {
                if let (Some(x), Some(y)) = (w.get_mut(i), n.get(i)) {
                    *x = *x * level + *y * level_now;
                }
            }
        }
        self.peaks = Peaks::default();
        for (p, c) in self.peaks.0.iter_mut().zip(wait.iter()) {
            *p = c.iter().take(frames).fold(0.0f32, |m, x| m.max(x.abs()));
        }
    }

    /// Ends the block of `frames`: delays and levels the bus and plays it on its path. `out` is the
    /// main mix as it goes to playback, `physical` the device's channels, `aux` and
    /// `master` the waits of [`super::MixEngine`]'s delay compensation, `main` the device channels
    /// the main mix plays on ([`main_device_channels`]).
    pub(crate) fn finish(
        &mut self,
        s: &Session,
        frames: usize,
        (aux, master): (usize, usize),
        main: Range<usize>,
        out: &mut [Vec<f32>],
        physical: &mut [Vec<f32>],
    ) {
        let (Some(mode), Some(path)) = (self.mode, self.path) else { return };
        let nd = self.channels;
        let Some(wait) = self.wait.get_mut(..nd) else { return };
        // The panners' LFE sends, low-passed, onto the LFE channel.
        let lfe_channel = self.fmt.speakers().iter().position(|x| *x == super::Speaker::Lfe).filter(|c| *c < nd);
        if let (Some(c), Some([fw, fn_, fs]), true) = (lfe_channel, self.lfe_filters.as_mut(), self.lfe_hz > 0.0) {
            let shadow = self.shadow.get_mut(c);
            for (filter, acc, dst) in
                [(fw, &self.lfe_wait, wait.get_mut(c)), (fn_, &self.lfe_now, self.now.get_mut(c)), (fs, &self.lfe_shadow, shadow)]
            {
                filter.filter(self.lfe_hz, self.sample_rate, std::slice::from_ref(acc), 0..frames, &ONE);
                if let (Some(dst), Some(out)) = (dst, filter.buf.first()) {
                    for (x, y) in dst.iter_mut().zip(out).take(frames) {
                        *x += *y;
                    }
                }
            }
        } else if let Some(filters) = &mut self.lfe_filters {
            // Off: nothing rings on when it comes back.
            filters.iter_mut().for_each(super::lfe::LfeFeed::reset);
        }
        self.wait_line.set(aux, MAX_CHANNELS);
        if self.planned {
            // The plan's taps waited already (`aux` is 0): the line keeps what they would be without,
            // which the strip delay lines read once they take over.
            if let Some(shadow) = self.shadow.get_mut(..nd) {
                self.wait_line.process(shadow, frames);
            }
        } else {
            self.wait_line.process(wait, frames);
        }
        self.bus_line.set(master, MAX_CHANNELS);
        self.bus_line.process(wait, frames);
        if let Some(now) = self.now.get_mut(..nd) {
            self.now_line.set(master, MAX_CHANNELS);
            self.now_line.process(now, frames);
        }
        self.apply_level(s, mode, frames, (aux, master));
        let Some(wait) = self.wait.get_mut(..nd) else { return };
        // Where the bus plays, and whether that takes the main mix's place. While leaving, where it
        // played: the path may be gone.
        let (lanes, overlap) = if self.leaving.is_some() {
            (self.lanes.clone(), self.overlap)
        } else {
            let lanes = if path == 0 {
                (!main.is_empty()).then(|| main.clone())
            } else {
                s.outputs.get(path).and_then(|p| playable_lanes(p, physical.len(), &self.unplayable))
            };
            let overlap = lanes.as_ref().is_some_and(|l| l.start < main.end && main.start < l.end);
            (lanes, overlap)
        };
        // The mute of each kind of tap, waiting as long as those taps do.
        let on = |any: bool| if overlap && any { 1.0 } else { 0.0 };
        let (target, target_now) = (on(self.any), on(self.any_now));
        self.mute_line.set(aux + master, 1);
        // A monitored input that turns into a waiting track (a punch-out) hands its mute to the long
        // line, which starts where the mute is: the main mix stays out until the track arrives.
        if std::mem::take(&mut self.handover) && overlap {
            self.mute = self.mute.max(self.mute_now);
            self.mute_line.raise_to(self.mute_now);
        }
        if self.hold.is_none() && !self.any && !self.any_now {
            // Nothing listened after a reset: the main mix is not held muted.
            self.hold_value = 0.0;
        }
        if self.fresh_block {
            // After a play or a locate the main mix's mute is where it is heading, also through the lines.
            (self.mute, self.mute_now) = (target, target_now);
            self.hold_value = target.max(target_now);
        }
        let (start, start_now) = (self.mute, self.mute_now);
        (self.mute, self.mute_now) = (ramp_end(start, target, frames), ramp_end(start_now, target_now, frames));
        for (env, start, target) in [(&mut self.mute_env, start, target), (&mut self.mute_now_env, start_now, target_now)] {
            if let Some(env) = env.first_mut() {
                for (i, e) in env.iter_mut().take(frames).enumerate() {
                    *e = ramp_at(start, target, i);
                }
            }
        }
        self.mute_line.process(&mut self.mute_env, frames);
        self.mute_now_line.set(master, 1);
        self.mute_now_line.process(&mut self.mute_now_env, frames);
        let hold = *self.hold.get_or_insert(aux + master);
        let (Some(env), Some(now)) = (self.mute_env.first_mut(), self.mute_now_env.first()) else { return };
        for (i, (e, n)) in env.iter_mut().zip(now).take(frames).enumerate() {
            *e = e.max(*n);
            if i < hold {
                *e = e.max(self.hold_value);
            }
        }
        self.hold = Some(hold.saturating_sub(frames));
        if hold <= frames {
            self.hold_value = 0.0;
        }
        // The main mix is muted while the envelope says so, also in the block a path stops
        // sharing its channels; the path's own channels only while it shares them.
        let muting = env.iter().take(frames).any(|m| *m > 0.0);
        if muting {
            mute_by(out.iter_mut(), env, frames);
        }
        if overlap && let Some(l) = lanes.clone() {
            mute_by(physical.get_mut(l).into_iter().flatten(), env, frames);
        }
        (self.lanes, self.overlap) = (lanes.clone(), overlap);
        if lanes.is_none() {
            // Heard nowhere (the path isn't on the device): the meter shows nothing either.
            self.peaks = Peaks::default();
        }
        if let Some(lanes) = lanes {
            let dst = if path == 0 { Some(out) } else { physical.get_mut(lanes) };
            for (d, c) in dst.into_iter().flatten().zip(wait.iter()) {
                for (x, y) in d.iter_mut().zip(c).take(frames) {
                    *x += *y;
                }
            }
        }
        // Left: done once the taps have faded and the lines and the mute have played them out.
        if let Some(done) = self.leaving.as_mut() {
            *done += frames;
            if *done >= FADE + aux + master && self.mute == 0.0 && self.mute_now == 0.0 {
                // The meter still reads this block's fade out.
                let peaks = self.peaks;
                self.end_listening();
                self.reset();
                // Not a play or a locate: what comes next (the path elsewhere) fades in as usual.
                (self.peaks, self.fresh) = (peaks, false);
            }
        }
    }
}

/// Which of a strip's frames [`Listen::add_tap`] adds.
#[derive(Clone, Copy)]
enum Part {
    /// All of them, its input at once.
    All,
    /// All but its input, which waits in its own lines.
    Waiting,
    /// What those lines play, its input `kept` frames later.
    Kept(usize),
}

/// Without the path plan, feeds the input frames of `strip`'s block of `frames` into its kept lines,
/// `kept` frames ahead and at their tap's fade (`post` for AFL, `pre` for PFL, each from a gain to
/// another), and leaves what they play in `listen_buf` and `outbuf` ([`Strip::listen_kept`]).
fn feed_kept(strip: &mut Strip, frames: usize, kept: usize, post: (f32, f32), pre: (f32, f32)) {
    let live = match kept {
        // Nothing waits: only what they hold plays.
        0 => 0..0,
        _ if strip.heard_whole_block() => 0..frames,
        _ => strip.heard.start.min(frames)..strip.heard.end.min(frames),
    };
    let has_pre = strip.pre.len() == strip.buf.len() && strip.pre.first().is_some_and(|c| c.len() >= frames);
    let fill = |dst: &mut Vec<Vec<f32>>, src: &[Vec<f32>], (start, target): (f32, f32)| {
        super::fill_from(dst, src, frames);
        for c in dst.iter_mut() {
            for (i, x) in c.iter_mut().take(frames).enumerate() {
                *x *= ramp_at(start, target, i);
            }
        }
    };
    fill(&mut strip.listen_buf, &strip.buf, post);
    strip.listen_kept.process_only(&mut strip.listen_buf, frames, live.clone(), kept);
    // Without a pre-fader signal this block, only what the line holds plays.
    fill(&mut strip.outbuf, if has_pre { &strip.pre } else { &strip.buf }, if has_pre { pre } else { (0.0, 0.0) });
    strip.listen_kept_pre.process_only(&mut strip.outbuf, frames, live, kept);
}

/// Under the path plan, feeds `strip`'s listen lines with its block of `frames`, `wait` long
/// ([`Strip::listen_post`]); in a block the plan doesn't line up (`None`), forgets what they hold, as it
/// is no longer the audio just before. `aux`: the strip is an aux, whose pre-fader line is its own.
fn feed_planned(strip: &mut Strip, aux: bool, planned: Option<usize>, frames: usize) {
    let Some(wait) = planned else {
        strip.listen_post.clear();
        strip.listen_pre.clear();
        return;
    };
    let (ch, heard) = (strip.buf.len(), strip.heard.clone());
    // Short of history (back in AFL/PFL, or the path plan just took over, or a longer wait): the
    // strip's own lines hold what it played, undelayed, and fill the rest.
    strip.listen_post.set(wait, ch);
    if strip.listen_post.held() < wait {
        super::strip::prime_from(&mut strip.listen_post, &strip.align, frames, &mut strip.listen_buf);
    }
    super::fill_from(&mut strip.listen_buf, &strip.buf, frames);
    strip.listen_post.process_around(&mut strip.listen_buf, frames, heard.clone());
    if !aux && strip.pre.len() == ch && strip.pre.first().is_some_and(|c| c.len() >= frames) {
        strip.listen_pre.set(wait, ch);
        if strip.listen_pre.held() < wait {
            super::strip::prime_from(&mut strip.listen_pre, &strip.align_pre, frames, &mut strip.outbuf);
        }
        super::fill_from(&mut strip.outbuf, &strip.pre, frames);
        strip.listen_pre.process_around(&mut strip.outbuf, frames, heard);
    }
}

/// Every sample of `channels` times `1 - env` at its frame.
fn mute_by<'a>(channels: impl Iterator<Item = &'a mut Vec<f32>>, env: &[f32], frames: usize) {
    for c in channels {
        for (x, m) in c.iter_mut().zip(env).take(frames) {
            *x *= 1.0 - m;
        }
    }
}

/// The routing gains from a listened source into the bus: as any route, except into a mono path,
/// which takes the sum of the source's stereo pan outputs at unity (a mono track in the middle is
/// both its -3 dB sides added, one panned hard to a side is heard at its full level).
fn listen_matrix(src_fmt: ChannelFormat, ns: usize, fmt: ChannelFormat, nd: usize, spec: &PanSpec<'_>, law: PanLaw) -> super::pan::Matrix {
    if nd != 1 {
        return build_matrix(src_fmt, ns, fmt, nd, spec, law);
    }
    let stereo = build_matrix(src_fmt, ns, ChannelFormat::Stereo, 2, spec, law);
    let mut m = super::pan::Matrix::SILENT;
    for (row, from) in m.iter_mut().zip(stereo.iter()).take(ns.min(super::PANNED_CHANNELS)) {
        if let (Some(d), Some(l), Some(r)) = (row.first_mut(), from.first(), from.get(1)) {
            *d = l + r;
        }
    }
    m
}

/// The fade gain at frame `i` of a block that starts at `start` and heads for `target` (0 or 1),
/// moving `1 / FADE` a frame.
fn ramp_at(start: f32, target: f32, i: usize) -> f32 {
    let moved = (i + 1) as f32 / FADE as f32;
    if start < target { (start + moved).min(target) } else { (start - moved).max(target) }
}

/// Where [`ramp_at`] ends a block of `frames`.
fn ramp_end(start: f32, target: f32, frames: usize) -> f32 {
    if frames == 0 { start } else { ramp_at(start, target, frames - 1) }
}

/// Gains that take the first channel as it is.
const ONE: [f32; super::PANNED_CHANNELS] = {
    let mut g = [0.0; super::PANNED_CHANNELS];
    g[0] = 1.0;
    g
};

/// `lfe += Σ src[s] × gains[s] × g` over `span`, `g` fading as in [`add_faded`]. No allocation.
fn add_lfe(src: &[Vec<f32>], span: Range<usize>, lfe: &mut [f32], gains: &[f32; super::PANNED_CHANNELS], start: f32, target: f32) {
    for (input, g) in src.iter().zip(gains).filter(|(_, g)| **g != 0.0) {
        for i in span.clone() {
            if let (Some(o), Some(x)) = (lfe.get_mut(i), input.get(i)) {
                *o += x * g * ramp_at(start, target, i);
            }
        }
    }
}

/// `dst[d] += src[s] × m[s][d] × g` over `span`, where `g` fades from `start` towards `target` along
/// the block ([`ramp_at`]). No allocation.
fn add_faded(src: &[Vec<f32>], span: Range<usize>, dst: &mut [Vec<f32>], m: &super::pan::Matrix, start: f32, target: f32) {
    if start == target {
        apply_matrix_span(src, span, dst, m, target);
        return;
    }
    let width = dst.len();
    let mut add = |s: usize, d: usize, g: f32| {
        let (Some(input), Some(out)) = (src.get(s), dst.get_mut(d)) else { return };
        for i in span.clone() {
            if let (Some(o), Some(x)) = (out.get_mut(i), input.get(i)) {
                *o += x * g * ramp_at(start, target, i);
            }
        }
    };
    for (s, row) in m.iter().enumerate().take(src.len()) {
        for (d, g) in row.iter().enumerate().take(width) {
            if *g != 0.0 {
                add(s, d, *g);
            }
        }
    }
    // Channels past the panned ones (Ambisonics) go channel for channel.
    for c in m.straight() {
        add(c, c, 1.0);
    }
}
